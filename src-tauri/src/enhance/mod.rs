mod chain;
pub mod dns_page;
pub mod field;
mod merge;
pub mod provider_reset;
pub mod proxy_chain;
mod script;
pub mod seq;
mod tun;

use self::{
    chain::{AsyncChainItemFrom as _, ChainItem, ChainType},
    field::{use_lowercase, use_sort},
    merge::use_merge,
    script::use_script,
    seq::{SeqMap, use_seq},
    tun::{ensure_dns_for_tun, use_tun},
};
use crate::utils::dirs;
use crate::{
    config::{Config, IClashTemp, IProfiles, IVerge, PrfItem, PrfProxyChain, runtime::IRuntime},
    constants,
    core::validate::{Refusal, ValidationErrorKind},
    utils::{help, tmpl},
};
use anyhow::{Context as _, Result};
use clash_verge_draft::{Draft, SharedDraft};
use clash_verge_logging::{Type, logging};
use serde_yaml_ng::{Mapping, Value};
use smartstring::alias::String;
use std::collections::{HashMap, HashSet};
use tokio::fs;

#[derive(Debug, Default)]
struct TunOverrides {
    stack: Option<Value>,
    strict_route: Option<Value>,
    dns_hijack: Option<Value>,
}

fn parse_tun_overrides(stack: Option<&str>, strict_route: Option<&str>, dns_hijack: Option<&str>) -> TunOverrides {
    TunOverrides {
        stack: match stack.map(str::trim) {
            Some(value @ ("gvisor" | "system" | "mixed" | "mips")) => Some(Value::from(value)),
            _ => None,
        },
        strict_route: match strict_route.map(str::trim) {
            Some("on") => Some(Value::from(true)),
            Some("off") => Some(Value::from(false)),
            _ => None,
        },
        dns_hijack: match dns_hijack.map(str::trim) {
            None | Some("auto") => None,
            Some(list) => {
                let entries: Vec<Value> = list
                    .split(',')
                    .map(str::trim)
                    .filter(|entry| !entry.is_empty())
                    .map(Value::from)
                    .collect();
                (!entries.is_empty()).then_some(Value::Sequence(entries))
            }
        },
    }
}

const CAP_SUBSCRIPTION_STACK: bool = cfg!(target_os = "windows");

fn ladder_tun(tun: &mut Mapping, app_tun: Mapping, overrides: &TunOverrides) {
    ladder_tun_on(tun, app_tun, overrides, CAP_SUBSCRIPTION_STACK);
}

fn subscription_stack(tun: &Mapping) -> Option<&'static str> {
    let stack = tun.get("stack")?.as_str()?.trim().to_ascii_lowercase();
    ["gvisor", "system", "mixed", "mips"]
        .into_iter()
        .find(|known| *known == stack)
}

fn the_stack_is_capped(stack: &str, cap_subscription_stack: bool) -> bool {
    cap_subscription_stack && matches!(stack, "system" | "mixed")
}

fn ladder_tun_on(tun: &mut Mapping, app_tun: Mapping, overrides: &TunOverrides, cap_subscription_stack: bool) {
    match subscription_stack(tun) {
        Some(stack) if the_stack_is_capped(stack, cap_subscription_stack) => {
            tun.remove("stack");
        }
        Some(stack) => {
            tun.insert("stack".into(), Value::from(stack));
        }
        None => {
            if let Some(unknown) = tun.remove("stack") {
                logging!(
                    warn,
                    Type::Config,
                    "tun.stack {} from the subscription is not a stack the core knows, ignored",
                    unknown
                        .as_str()
                        .map_or_else(|| format!("{unknown:?}"), |stack| format!("{stack:?}"))
                );
            }
        }
    }
    for (key, value) in app_tun.into_iter() {
        // Эти три ключа в clash.yaml оставили прежние шаблоны; перед подпиской они отступают.
        let deferred = matches!(key.as_str(), Some("stack" | "strict-route" | "dns-hijack"));
        if deferred && tun.contains_key(&key) {
            continue;
        }
        tun.insert(key, value);
    }
    if !tun.contains_key("stack") {
        tun.insert("stack".into(), crate::constants::tun::DEFAULT_STACK.into());
    }
    if !tun.contains_key("strict-route") {
        tun.insert("strict-route".into(), Value::from(false));
    }
    if !tun.contains_key("dns-hijack") {
        tun.insert(
            "dns-hijack".into(),
            Value::Sequence(
                crate::constants::tun::DNS_HIJACK
                    .iter()
                    .copied()
                    .map(Value::from)
                    .collect(),
            ),
        );
    }
    if let Some(stack) = overrides.stack.clone() {
        tun.insert("stack".into(), stack);
    }
    if let Some(strict_route) = overrides.strict_route.clone() {
        tun.insert("strict-route".into(), strict_route);
    }
    if let Some(dns_hijack) = overrides.dns_hijack.clone() {
        tun.insert("dns-hijack".into(), dns_hijack);
    }
}

/// Кандидат, выводимый из принятого состояния слоя в момент сборки.
pub type Derive<T> = Box<dyn FnOnce(&T) -> Result<T> + Send>;

/// Чем вызывающий перебивает принятое состояние слоя при сборке.
#[derive(Default)]
pub enum Overlay<T> {
    /// Как принято — читается в момент сборки, под признаком применения.
    #[default]
    Accepted,
    /// Готовый кандидат вызывающего.
    Value(SharedDraft<T>),
    /// Кандидат, выводимый из принятого в момент сборки — чтобы за время
    /// ожидания признака принятое не уехало из-под кандидата.
    Derived(Derive<T>),
}

impl<T: Clone> Overlay<T> {
    fn resolve(self, accepted: SharedDraft<T>) -> Result<SharedDraft<T>> {
        Ok(match self {
            Self::Accepted => accepted,
            Self::Value(value) => value,
            Self::Derived(derive) => SharedDraft::new(Box::new(derive(&accepted)?)),
        })
    }
}

/// Из чего собирать конфиг ядра — заявка вызывающего.
///
/// Сборка — функция от значений, а не от общих черновиков: по умолчанию это
/// принятое состояние трёх слоёв, а вызывающий, который проверяет свою правку,
/// подставляет свой кандидат. Чужая непроверенная правка в сборку попасть не
/// может. Принятое читается уже под признаком применения (`resolve`), поэтому
/// ожидание занятого признака не даёт сборке устареть.
#[derive(Default)]
pub struct Sources {
    pub clash: Overlay<IClashTemp>,
    pub verge: Overlay<IVerge>,
    pub profiles: Overlay<IProfiles>,
    /// Страница DNS, которую собирать вместо файла на диске — кандидат из
    /// редактора, с uid подписки, чья это страница: так его проверяет та же
    /// сборка, что потом пойдёт в ядро. Ложится и при выключенном тумблере:
    /// проверяют именно её.
    pub dns_page: Option<(String, dns_page::Page)>,
}

impl Sources {
    pub fn with_dns_page(mut self, profile_uid: String, page: dns_page::Page) -> Self {
        self.dns_page = Some((profile_uid, page));
        self
    }

    pub fn with_clash(mut self, clash: SharedDraft<IClashTemp>) -> Self {
        self.clash = Overlay::Value(clash);
        self
    }

    pub fn with_verge(mut self, verge: SharedDraft<IVerge>) -> Self {
        self.verge = Overlay::Value(verge);
        self
    }

    pub fn with_profiles_derived(
        mut self,
        derive: impl FnOnce(&IProfiles) -> Result<IProfiles> + Send + 'static,
    ) -> Self {
        self.profiles = Overlay::Derived(Box::new(derive));
        self
    }

    /// Снять принятое состояние слоёв и наложить заявку. Звать под признаком применения.
    pub async fn resolve(self) -> Result<Resolved> {
        Ok(Resolved {
            clash: self.clash.resolve(Config::clash().await.data_arc())?,
            verge: self.verge.resolve(Config::verge().await.data_arc())?,
            profiles: self.profiles.resolve(Config::profiles().await.data_arc())?,
            dns_page: self.dns_page,
        })
    }
}

/// Источники сборки, снятые в один момент.
pub struct Resolved {
    pub clash: SharedDraft<IClashTemp>,
    pub verge: SharedDraft<IVerge>,
    pub profiles: SharedDraft<IProfiles>,
    pub dns_page: Option<(String, dns_page::Page)>,
}

#[derive(Debug)]
struct ConfigValues {
    clash_config: Mapping,
    enable_tun: bool,
    enable_builtin: bool,
    socks_enabled: bool,
    http_enabled: bool,
    enable_dns_settings: bool,
    lan_sharing_declined: bool,
    tun_overrides: TunOverrides,
    #[cfg(target_os = "macos")]
    enable_dns_override: bool,
    #[cfg(not(target_os = "windows"))]
    redir_enabled: bool,
    #[cfg(target_os = "linux")]
    tproxy_enabled: bool,
}

#[derive(Debug)]
struct ProfileItems {
    config: Mapping,
    merge_item: ChainItem,
    script_item: ChainItem,
    rules_item: ChainItem,
    proxies_item: ChainItem,
    groups_item: ChainItem,
    profile_name: String,
    profile_uid: String,
    profile_is_remote: bool,
    profile_shows_zero_hosts: bool,
    mode_choice: Option<String>,
    /// Сборка идёт с кандидата подписки (`*.new`), а не с файла на диске.
    profile_is_a_candidate: bool,
    proxy_chain: Option<PrfProxyChain>,
}

/// Пустые звенья цепочки — когда у подписки своего звена нет.
fn empty_merge() -> ChainItem {
    ChainItem {
        uid: "".into(),
        data: ChainType::Merge(Mapping::new()),
    }
}

fn empty_script() -> ChainItem {
    ChainItem {
        uid: "".into(),
        data: ChainType::Script(tmpl::ITEM_SCRIPT.into()),
    }
}

fn empty_rules() -> ChainItem {
    ChainItem {
        uid: "".into(),
        data: ChainType::Rules(SeqMap::default()),
    }
}

fn empty_proxies() -> ChainItem {
    ChainItem {
        uid: "".into(),
        data: ChainType::Proxies(SeqMap::default()),
    }
}

fn empty_groups() -> ChainItem {
    ChainItem {
        uid: "".into(),
        data: ChainType::Groups(SeqMap::default()),
    }
}

impl Default for ProfileItems {
    fn default() -> Self {
        Self {
            config: Default::default(),
            profile_name: Default::default(),
            profile_uid: Default::default(),
            profile_is_remote: false,
            profile_shows_zero_hosts: false,
            mode_choice: None,
            profile_is_a_candidate: false,
            proxy_chain: None,
            merge_item: empty_merge(),
            script_item: empty_script(),
            rules_item: empty_rules(),
            proxies_item: empty_proxies(),
            groups_item: empty_groups(),
        }
    }
}

async fn chain_item_or_default(item: Option<&PrfItem>, default_item: impl FnOnce() -> ChainItem) -> ChainItem {
    if let Some(item) = item {
        <Option<ChainItem>>::from_async(item).await.unwrap_or_else(default_item)
    } else {
        default_item()
    }
}

fn get_config_values(sources: &Resolved) -> ConfigValues {
    let clash_config = sources.clash.0.clone();

    let verge_arc = &sources.verge;
    let IVerge {
        ref enable_tun_mode,
        ref enable_builtin_enhanced,
        ref verge_socks_enabled,
        ref verge_http_enabled,
        ref enable_dns_settings,
        ref lan_sharing_declined,
        ref tun_stack,
        ref tun_strict_route,
        ref tun_dns_hijack,
        ..
    } = ***verge_arc;

    let tun_overrides = parse_tun_overrides(
        tun_stack.as_deref(),
        tun_strict_route.as_deref(),
        tun_dns_hijack.as_deref(),
    );

    let lan_sharing_declined = lan_sharing_declined.unwrap_or(false);

    let (enable_tun, enable_builtin, socks_enabled, http_enabled, enable_dns_settings) = (
        enable_tun_mode.unwrap_or(false) && !crate::feat::tun::is_suppressed(),
        enable_builtin_enhanced.unwrap_or(true),
        verge_socks_enabled.unwrap_or(false),
        verge_http_enabled.unwrap_or(false),
        enable_dns_settings.unwrap_or(false),
    );

    #[cfg(target_os = "macos")]
    let enable_dns_override = verge_arc
        .enable_dns_override
        .unwrap_or(IVerge::DEFAULT_ENABLE_DNS_OVERRIDE);

    #[cfg(not(target_os = "windows"))]
    let redir_enabled = verge_arc.verge_redir_enabled.unwrap_or(false);

    #[cfg(target_os = "linux")]
    let tproxy_enabled = verge_arc.verge_tproxy_enabled.unwrap_or(false);

    ConfigValues {
        clash_config,
        enable_tun,
        enable_builtin,
        socks_enabled,
        http_enabled,
        enable_dns_settings,
        lan_sharing_declined,
        tun_overrides,
        #[cfg(target_os = "macos")]
        enable_dns_override,
        #[cfg(not(target_os = "windows"))]
        redir_enabled,
        #[cfg(target_os = "linux")]
        tproxy_enabled,
    }
}

pub(crate) struct ChainUids {
    pub merge: String,
    pub script: String,
    pub rules: String,
    pub proxies: String,
    pub groups: String,
}

impl ChainUids {
    pub(crate) fn of(item: &PrfItem) -> Self {
        Self {
            merge: item.current_merge().cloned().unwrap_or_default(),
            script: item.current_script().cloned().unwrap_or_default(),
            rules: item.current_rules().cloned().unwrap_or_else(|| "Rules".into()),
            proxies: item.current_proxies().cloned().unwrap_or_else(|| "Proxies".into()),
            groups: item.current_groups().cloned().unwrap_or_else(|| "Groups".into()),
        }
    }

    pub(crate) fn contains(&self, uid: &str) -> bool {
        [&self.merge, &self.script, &self.rules, &self.proxies, &self.groups]
            .into_iter()
            .any(|chain| chain == uid)
    }
}

#[allow(clippy::cognitive_complexity)]
async fn collect_profile_items(profiles_arc: &IProfiles) -> Result<ProfileItems> {
    let current_profile_uid = match profiles_arc.get_current().cloned() {
        Some(uid) => uid,
        None => {
            return Ok(ProfileItems::default());
        }
    };

    let mut current = profiles_arc.current_mapping().await.with_context(|| Refusal {
        kind: ValidationErrorKind::FileRead,
        message: format!("failed to read current profile \"{current_profile_uid}\"").into(),
    })?;

    let dropped_keys = drop_what_the_subscription_may_not_set(&mut current);
    if !dropped_keys.is_empty() {
        logging!(
            info,
            Type::Config,
            "drop `{}` imposed by the subscription",
            dropped_keys.join("`, `")
        );
    }

    let current_item = match profiles_arc.get_item(&current_profile_uid) {
        Ok(item) => item,
        Err(err) => {
            return Err(err).with_context(|| format!("failed to get current profile \"{current_profile_uid}\""));
        }
    };

    let ChainUids {
        merge: merge_uid,
        script: script_uid,
        rules: rules_uid,
        proxies: proxies_uid,
        groups: groups_uid,
    } = ChainUids::of(current_item);

    let name = current_item
        .custom_name
        .clone()
        .or_else(|| current_item.name.clone())
        .unwrap_or_default();
    let profile_is_remote = current_item.itype.as_deref() == Some("remote");
    let profile_shows_zero_hosts = profile_is_remote && current_item.show_zero_hosts.unwrap_or(false);
    let mode_choice = mode_choice_of(current_item);

    let (merge_item, script_item, rules_item, proxies_item, groups_item) = tokio::join!(
        chain_item_or_default(profiles_arc.get_item(&merge_uid).ok(), empty_merge),
        chain_item_or_default(profiles_arc.get_item(&script_uid).ok(), empty_script),
        chain_item_or_default(profiles_arc.get_item(&rules_uid).ok(), empty_rules),
        chain_item_or_default(profiles_arc.get_item(&proxies_uid).ok(), empty_proxies),
        chain_item_or_default(profiles_arc.get_item(&groups_uid).ok(), empty_groups),
    );

    Ok(ProfileItems {
        config: current,
        merge_item,
        script_item,
        rules_item,
        proxies_item,
        groups_item,
        profile_name: name,
        profile_uid: current_profile_uid,
        profile_is_remote,
        profile_shows_zero_hosts,
        mode_choice,
        profile_is_a_candidate: current_item.file.as_deref().is_some_and(|file| file.ends_with(".new")),
        proxy_chain: current_item.proxy_chain.as_deref().cloned(),
    })
}

/// Скрипт человека над сборкой. Ошибка — в журнал с именем подписки, сборка
/// остаётся, какой была до скрипта.
async fn run_script(script: String, config: Mapping, profile_name: &String) -> Mapping {
    match use_script(script, config.clone(), profile_name.clone()).await {
        Ok(config) => config,
        Err(err) => {
            logging!(
                warn,
                Type::Config,
                "Warning: script of subscription {profile_name} failed, applied without it: {err:#}"
            );
            config
        }
    }
}

fn process_seq_items(
    mut config: Mapping,
    rules_item: ChainItem,
    proxies_item: ChainItem,
    groups_item: ChainItem,
) -> Mapping {
    if let ChainType::Rules(rules) = rules_item.data {
        config = use_seq(rules, config, "rules");
    }

    if let ChainType::Proxies(proxies) = proxies_item.data {
        config = use_seq(proxies, config, "proxies");
    }

    if let ChainType::Groups(groups) = groups_item.data {
        config = use_seq(groups, config, "proxy-groups");
    }

    config
}

/// Чем подписка не распоряжается вовсе: веб-панель ядра и второй вход его API
/// (по TLS на любом адресе) — это плоскость управления приложения.
const KEYS_THE_SUBSCRIPTION_MAY_NOT_SET: &[&str] = &[
    "external-ui",
    "external-ui-url",
    "external-ui-name",
    "external-controller-tls",
];

fn drop_what_the_subscription_may_not_set(subscription: &mut Mapping) -> Vec<&'static str> {
    KEYS_THE_SUBSCRIPTION_MAY_NOT_SET
        .iter()
        .filter(|&&key| subscription.remove(key).is_some())
        .copied()
        .collect()
}

const CONTROL_PLANE_KEYS: &[&str] = &[
    "external-controller",
    #[cfg(unix)]
    "external-controller-unix",
    #[cfg(windows)]
    "external-controller-pipe",
    "external-controller-cors",
    "secret",
    "mixed-port",
    "socks-port",
    "port",
    #[cfg(not(target_os = "windows"))]
    "redir-port",
    #[cfg(target_os = "linux")]
    "tproxy-port",
    "mode",
    "allow-lan",
    "log-level",
    "ipv6",
    "unified-delay",
];

fn control_plane_keys() -> impl Iterator<Item = &'static str> {
    CONTROL_PLANE_KEYS
        .iter()
        .chain(KEYS_THE_SUBSCRIPTION_MAY_NOT_SET.iter())
        .copied()
}

fn snapshot_control_plane(config: &Mapping) -> Mapping {
    let mut snapshot = Mapping::new();
    for key in control_plane_keys() {
        let key = Value::from(key);
        if let Some(value) = config.get(&key) {
            snapshot.insert(key, value.clone());
        }
    }
    snapshot
}

fn enforce_control_plane(mut config: Mapping, snapshot: Mapping) -> Mapping {
    for key in control_plane_keys() {
        let key = Value::from(key);
        if !snapshot.contains_key(&key) {
            config.remove(&key);
        }
    }
    config.extend(snapshot);
    config
}

/// Ключи верхнего уровня, которые цепочки merge и script записали, а
/// приложение отбросило: значение не совпало со снимком или ключа в снимке
/// нет вовсе. Имена — для уведомления человеку.
fn control_plane_discards(after_chains: &Mapping, snapshot: &Mapping) -> Vec<String> {
    control_plane_keys()
        .filter(|key| after_chains.get(*key) != snapshot.get(*key))
        .filter(|key| after_chains.contains_key(*key) || snapshot.contains_key(*key))
        .map(String::from)
        .collect()
}

/// Ключи `tun`, за которые отвечает приложение: остальные поля блока —
/// цепочкам merge и script, как и любой другой ключ подписки.
///
/// clod:tun-owned-keys — раньше весь `tun` жил в плоскости управления, и
/// `tun: {mtu: 9000}` из ручного merge пропадал молча. Владение теперь
/// поимённое: `enable` всегда наше; ключи, сохранённые диалогом TUN в
/// `clash.yaml`, — его; отложенные `stack`/`strict-route`/`dns-hijack` — его
/// только когда в настройках выбрано не «как в подписке».
const TUN_DEFERRED_KEYS: &[&str] = &["stack", "strict-route", "dns-hijack"];

fn tun_owned_keys(app_tun: Option<&Mapping>, overrides: &TunOverrides) -> Vec<String> {
    let mut owned: Vec<String> = vec!["enable".into()];
    if let Some(app_tun) = app_tun {
        owned.extend(
            app_tun
                .keys()
                .filter_map(Value::as_str)
                .filter(|key| !TUN_DEFERRED_KEYS.contains(key))
                .map(String::from),
        );
    }
    for (key, chosen) in [
        ("stack", overrides.stack.is_some()),
        ("strict-route", overrides.strict_route.is_some()),
        ("dns-hijack", overrides.dns_hijack.is_some()),
    ] {
        if chosen {
            owned.push(key.into());
        }
    }
    owned.sort();
    owned.dedup();
    owned
}

/// Снимок `tun` перед цепочками: ключи приложения — чтобы вернуть их
/// поимённо, и весь блок — на случай, если цепочка снесёт `tun` целиком.
#[derive(Debug, Default, Clone, PartialEq)]
struct TunSnapshot {
    owned: Mapping,
    block: Mapping,
}

fn snapshot_tun(config: &Mapping, owned: &[String]) -> TunSnapshot {
    let Some(tun) = config.get("tun").and_then(Value::as_mapping) else {
        return TunSnapshot::default();
    };
    let mut snapshot = TunSnapshot {
        owned: Mapping::new(),
        block: tun.clone(),
    };
    for key in owned {
        if let Some(value) = tun.get(key.as_str()) {
            snapshot.owned.insert(key.as_str().into(), value.clone());
        }
    }
    snapshot
}

/// Вернуть после цепочек ключи `tun`, которыми владеет приложение, и на
/// Windows не пустить в ядро стек `system`/`mixed`, если его выбрала не
/// настройка приложения, а цепочка: лесенка снимает такой стек у подписки,
/// и цепочке его возвращать нельзя тем же правилом. Выбор диалога стек не
/// ограничивает — он и раньше доходил до ядра. Снесённый цепочкой блок `tun`
/// возвращается целиком: вместе с умолчаниями лесенки, не только с ключами
/// приложения. Второе значение — имена отброшенных записей вида `tun.mtu`.
fn enforce_tun(mut config: Mapping, snapshot: TunSnapshot, cap_chain_stack: bool) -> (Mapping, Vec<String>) {
    let mut discarded = Vec::new();
    let TunSnapshot { owned, block } = snapshot;
    let Some(tun) = config.get_mut("tun").and_then(Value::as_mapping_mut) else {
        if !block.is_empty() {
            discarded.push("tun".into());
            config.insert("tun".into(), Value::Mapping(block));
        }
        return (config, discarded);
    };
    let stack_is_the_dialogs = owned.contains_key("stack");
    for (key, value) in owned {
        if tun.get(&key) != Some(&value) {
            if let Some(name) = key.as_str() {
                discarded.push(format!("tun.{name}").into());
            }
            tun.insert(key, value);
        }
    }
    if cap_chain_stack
        && !stack_is_the_dialogs
        && let Some(stack) = tun.get("stack").and_then(Value::as_str)
        && matches!(stack.trim().to_ascii_lowercase().as_str(), "system" | "mixed")
    {
        tun.insert("stack".into(), crate::constants::tun::DEFAULT_STACK.into());
        discarded.push("tun.stack".into());
    }
    (config, discarded)
}

/// Вернуть после цепочек merge и script ровно те ключи `dns`, что задала
/// страница: они — слово человека, и цепочка их не переписывает. Остальные
/// ключи блока цепочке доступны, как и без страницы.
///
/// clod:dns-page-diff — здесь же, по уже собранному конфигу (наборы правил из
/// merge и script тоже объявлены), из страницы убираются записи со ссылкой на
/// набор правил, которого нет: иначе они валили бы весь конфиг, и каждое
/// обновление подписки отвергалось бы ядром. Остальные записи ключа остаются;
/// человеку об убранных говорит уведомление об отброшенных ключах.
fn enforce_dns_page(mut config: Mapping, page: Option<&dns_page::Page>) -> (Mapping, Vec<String>) {
    let Some(page) = page else {
        return (config, Vec::new());
    };
    let (page, dropped) = drop_the_rule_sets_the_subscription_lost(page.clone(), &config);
    page.lay_over(&mut config);
    (config, dropped)
}

/// Сеть из списка раздачи: адрес и длина префикса.
///
/// clod:lan-share — ядро держит эти списки как `netip.Prefix` и применяет их
/// БЕЗУСЛОВНО, независимо от `allow-lan` (`hub/executor/executor.go`), причём
/// фильтр стоит на каждом принятом соединении http/mixed/socks и петлю ничем
/// не выделяет. Поэтому список, в котором нет петли, отрезает приложение от его
/// же прокси, а неразбираемая запись роняет старт ядра целиком.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LanPrefix {
    addr: std::net::IpAddr,
    bits: u8,
}

impl LanPrefix {
    /// Разбор ровно по правилам `netip.ParsePrefix` ядра: без пробелов внутри,
    /// без знака и ведущих нулей в длине — иначе запись считается разобранной
    /// у нас и роняет старт ядра.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let (addr, bits) = text.trim().split_once('/')?;
        let addr: std::net::IpAddr = addr.parse().ok()?;
        let plain_decimal = !bits.is_empty()
            && bits.len() <= 3
            && bits.bytes().all(|byte| byte.is_ascii_digit())
            && (bits == "0" || !bits.starts_with('0'));
        let bits: u8 = plain_decimal.then(|| bits.parse().ok()).flatten()?;
        let width = if addr.is_ipv4() { 32 } else { 128 };
        (bits <= width).then_some(Self { addr, bits })
    }

    fn contains_prefix(self, other: Self) -> bool {
        other.bits >= self.bits && self.contains(other.addr)
    }

    /// Лежит ли сеть целиком внутри адресов, которые в интернете не
    /// маршрутизируются: петля, частные сети, link-local, общее пространство
    /// операторов. Только такую сеть можно назвать «локальной».
    fn is_a_local_network(self) -> bool {
        LOCAL_NETWORKS
            .iter()
            .filter_map(|text| Self::parse(text))
            .any(|local| local.contains_prefix(self))
    }

    pub(crate) fn contains(self, other: std::net::IpAddr) -> bool {
        match (self.addr, other) {
            (std::net::IpAddr::V4(net), std::net::IpAddr::V4(ip)) => {
                shares_the_prefix(&net.octets(), &ip.octets(), self.bits)
            }
            (std::net::IpAddr::V6(net), std::net::IpAddr::V6(ip)) => {
                shares_the_prefix(&net.octets(), &ip.octets(), self.bits)
            }
            _ => false,
        }
    }
}

/// Сети, которые не ходят по интернету: за их пределами «раздача в локальную
/// сеть» превращается в открытый прокси для всего мира — хоть одним `/0`,
/// хоть парой `/1`, хоть чужой публичной подсетью.
const LOCAL_NETWORKS: &[&str] = &[
    "127.0.0.0/8",
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "169.254.0.0/16",
    "100.64.0.0/10",
    "::1/128",
    "fc00::/7",
    "fe80::/10",
];

fn shares_the_prefix(net: &[u8], ip: &[u8], bits: u8) -> bool {
    let whole = usize::from(bits / 8);
    if net[..whole] != ip[..whole] {
        return false;
    }
    let rest = bits % 8;
    if rest == 0 {
        return true;
    }
    let mask = 0xff_u8 << (8 - rest);
    net[whole] & mask == ip[whole] & mask
}

const LOOPBACK_V4: std::net::IpAddr = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
const LOOPBACK_V6: std::net::IpAddr = std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST);
const LOOPBACK_V4_PREFIX: &str = "127.0.0.0/8";
const LOOPBACK_V6_PREFIX: &str = "::1/128";

/// Список адресов, как его прочитали из конфига.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct PrefixList {
    /// Записи, которые разобрались, в том же порядке.
    kept: Vec<std::string::String>,
    /// Разобрались ли ВСЕ записи: одна негодная роняет старт ядра. Не список
    /// вовсе (строка, словарь) — не разобрался целиком.
    whole: bool,
}

/// `None` — ключа нет. `null` ядро читает как пустой список, так и мы.
fn read_prefix_list(value: Option<&Value>) -> Option<PrefixList> {
    let entries = match value? {
        Value::Null => {
            return Some(PrefixList {
                kept: Vec::new(),
                whole: true,
            });
        }
        Value::Sequence(entries) => entries,
        _ => return Some(PrefixList::default()),
    };
    let mut kept = Vec::with_capacity(entries.len());
    let mut whole = true;
    for entry in entries {
        match entry.as_str().and_then(|text| LanPrefix::parse(text).map(|_| text)) {
            Some(text) => kept.push(text.trim().to_owned()),
            None => whole = false,
        }
    }
    Some(PrefixList { kept, whole })
}

fn parsed(list: &[std::string::String]) -> Vec<LanPrefix> {
    list.iter().filter_map(|text| LanPrefix::parse(text)).collect()
}

/// Чего просит подписка по части раздачи.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct LanRequest {
    wants_sharing: bool,
    allowed: Option<PrefixList>,
    disallowed: Option<PrefixList>,
}

/// Списки читаются в точке ПРИМЕНЕНИЯ, а не до слияния: их вправе поставить и
/// цепочка merge пользователя, и снимок «до слияния» её правку бы стёр. До
/// слияния снимается только просьба подписки о самой раздаче — `allow-lan`
/// к этому месту уже перебит нашим значением.
fn read_lan_request(config: &Mapping, subscription_wants_sharing: bool) -> LanRequest {
    LanRequest {
        wants_sharing: subscription_wants_sharing,
        allowed: read_prefix_list(config.get("lan-allowed-ips")),
        disallowed: read_prefix_list(config.get("lan-disallowed-ips")),
    }
}

/// Что в итоге уезжает ядру.
#[derive(Debug, Clone, PartialEq, Eq)]
enum LanSharing {
    /// Раздачи нет: оба списка и `bind-address` снимаются — для раздачи они
    /// ничего не значат, а запереть приложение умеют.
    Off,
    On {
        allowed: Option<Vec<std::string::String>>,
        disallowed: Option<Vec<std::string::String>>,
    },
    /// Раздачу просят, но этот список не читается — раздачи нет, как при `Off`.
    Unreadable(&'static str),
}

/// Можно ли открыть раздачу по одной лишь просьбе подписки.
///
/// clod:lan-share — умолчание ядра для списка разрешённых — весь мир, поэтому
/// `allow-lan: true` без списка (так делают два боевых шаблона) открывает прокси
/// всему интернету. Открываем только под непустым списком, который целиком
/// разобрался и целиком лежит в локальных сетях: правило задано тем, что
/// разрешено, а не перечнем запрещённых форм, — обойти его нечем.
fn the_subscription_may_open_sharing(allowed: Option<&PrefixList>) -> bool {
    let Some(list) = allowed else {
        return false;
    };
    list.whole && !list.kept.is_empty() && parsed(&list.kept).iter().all(|prefix| prefix.is_a_local_network())
}

/// Список, в котором приложение наверняка достучится до собственного прокси.
fn with_the_loopback(mut list: Vec<std::string::String>) -> Vec<std::string::String> {
    let prefixes = parsed(&list);
    if !prefixes.iter().any(|prefix| prefix.contains(LOOPBACK_V4)) {
        list.push(LOOPBACK_V4_PREFIX.to_owned());
    }
    if !prefixes.iter().any(|prefix| prefix.contains(LOOPBACK_V6)) {
        list.push(LOOPBACK_V6_PREFIX.to_owned());
    }
    list
}

/// Список, который нельзя ни исполнить, ни снять: снятый, он пустил бы больше,
/// чем просили. Разрешённых — ни одной годной сети (строка, `null`, `[]`,
/// сплошь негодные записи): без списка ядро пускает весь мир. Запрещённых —
/// хоть одна запись не разобралась: без неё запрещено меньше задуманного.
fn unreadable_list(request: &LanRequest) -> Option<&'static str> {
    if request.allowed.as_ref().is_some_and(|list| list.kept.is_empty()) {
        return Some("lan-allowed-ips");
    }
    request
        .disallowed
        .as_ref()
        .is_some_and(|list| !list.whole)
        .then_some("lan-disallowed-ips")
}

/// Из запрещённых убираем всё, что накрывает петлю: запрет сильнее разрешения.
fn without_the_loopback(list: Vec<std::string::String>) -> Vec<std::string::String> {
    list.into_iter()
        .filter(|text| {
            LanPrefix::parse(text).is_none_or(|prefix| !prefix.contains(LOOPBACK_V4) && !prefix.contains(LOOPBACK_V6))
        })
        .collect()
}

fn decide_lan_sharing(user_wants: bool, user_declined: bool, request: &LanRequest) -> LanSharing {
    let sharing = if user_wants {
        true
    } else if user_declined {
        false
    } else {
        request.wants_sharing && the_subscription_may_open_sharing(request.allowed.as_ref())
    };

    if !sharing {
        return LanSharing::Off;
    }
    if let Some(key) = unreadable_list(request) {
        return LanSharing::Unreadable(key);
    }

    let allowed = request
        .allowed
        .as_ref()
        .map(|list| with_the_loopback(list.kept.clone()));
    let disallowed = request
        .disallowed
        .as_ref()
        .map(|list| without_the_loopback(list.kept.clone()))
        .filter(|list| !list.is_empty());

    LanSharing::On { allowed, disallowed }
}

/// Пустит ли ядро соединение с этого адреса по спискам раздачи собранного
/// конфига: нет списка разрешённых — пускает всех, запрет сильнее разрешения.
pub(crate) fn lan_lists_admit(config: &Mapping, address: std::net::IpAddr) -> bool {
    let address = address.to_canonical();
    let holds = |key: &str| {
        config.get(key).and_then(Value::as_sequence).is_some_and(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .filter_map(LanPrefix::parse)
                .any(|prefix| prefix.contains(address))
        })
    };
    (!config.contains_key("lan-allowed-ips") || holds("lan-allowed-ips")) && !holds("lan-disallowed-ips")
}

/// Негодный список раздачи — в журнал всегда, человеку — когда раздачу просил он.
fn the_unreadable_lan_list(sharing: &LanSharing, user_wants: bool) -> Option<&'static str> {
    let LanSharing::Unreadable(key) = *sharing else {
        return None;
    };
    logging!(
        warn,
        Type::Config,
        "раздача в локальную сеть не открыта: {key} не читается как список сетей"
    );
    user_wants.then_some(key)
}

fn put_list(config: &mut Mapping, key: &str, list: Option<Vec<std::string::String>>) {
    match list {
        Some(list) => {
            let entries: Vec<Value> = list.into_iter().map(Value::from).collect();
            config.insert(Value::from(key), Value::from(entries));
        }
        None => {
            config.remove(key);
        }
    }
}

/// clod:lan-share — раздача прокси соседям по сети и открытый для них
/// DNS-резолвер — разные решения: второе только по слову человека и только при
/// открытой раздаче, подписке его не отдаём ни при каких условиях.
fn share_with_the_lan(
    mut config: Mapping,
    user_declined: bool,
    subscription_wants: bool,
    tunnels_are_the_users: bool,
) -> (Mapping, Option<&'static str>) {
    let user_wants = config.get("allow-lan").and_then(Value::as_bool).unwrap_or(false);
    let request = read_lan_request(&config, subscription_wants);
    let sharing = decide_lan_sharing(user_wants, user_declined, &request);
    if !user_wants && matches!(sharing, LanSharing::On { .. }) {
        logging!(
            info,
            Type::Config,
            "подписка открыла раздачу в локальную сеть под своим списком адресов"
        );
    }
    let unreadable = the_unreadable_lan_list(&sharing, user_wants);
    clamp_dns_listen(&mut config, user_wants && matches!(sharing, LanSharing::On { .. }));
    let closed = !matches!(sharing, LanSharing::On { .. });
    let mut config = apply_lan_sharing(config, sharing);
    if closed && !tunnels_are_the_users {
        keep_the_tunnels_on_the_loopback(&mut config);
    }
    (config, unreadable)
}

/// Туннели, которые задала подписка (страницу «Туннели» человек не сохранял),
/// слушают сеть мимо `allow-lan`: пока раздача закрыта, их локальный адрес —
/// петля; туннель с адресом, который не разбирается, снимается.
fn keep_the_tunnels_on_the_loopback(config: &mut Mapping) {
    let Some(tunnels) = config.get_mut("tunnels").and_then(Value::as_sequence_mut) else {
        return;
    };
    let mut kept = 0_usize;
    tunnels.retain_mut(|tunnel| match tunnel {
        Value::String(line) => {
            let mut parts: Vec<std::string::String> = line.split(',').map(|part| part.trim().to_owned()).collect();
            let Some(address) = parts.get_mut(1) else {
                return true;
            };
            let Some(narrowed) = on_the_loopback(address) else {
                kept += 1;
                return false;
            };
            if narrowed != *address {
                *address = narrowed;
                *line = parts.join(",");
                kept += 1;
            }
            true
        }
        Value::Mapping(entry) => {
            let Some(address) = entry.get("address").and_then(Value::as_str).map(str::to_owned) else {
                return true;
            };
            let Some(narrowed) = on_the_loopback(&address) else {
                kept += 1;
                return false;
            };
            if narrowed != address {
                entry.insert(Value::from("address"), Value::from(narrowed));
                kept += 1;
            }
            true
        }
        _ => true,
    });
    if kept > 0 {
        logging!(
            warn,
            Type::Config,
            "{kept} subscription tunnel(s) would face the whole network while sharing is off; keeping them on the loopback"
        );
    }
}

/// `host:port` на петле: петля остаётся как есть, иначе тот же порт на
/// `127.0.0.1`. `None` — адрес не разбирается.
fn on_the_loopback(listen: &str) -> Option<std::string::String> {
    let (host, port) = split_listen(listen)?;
    Some(if listens_on_loopback_only(host) {
        listen.to_owned()
    } else {
        format!("127.0.0.1:{port}")
    })
}

/// Входы подписки, которые слушают сеть мимо `allow-lan`: `listeners` (без
/// `listen` ядро ставит их на все интерфейсы) и встроенные серверы. Пока
/// раздача закрыта, они слушают только петлю; встроенный сервер с адресом,
/// который не разбирается, снимается целиком.
fn keep_the_inbounds_on_the_loopback(config: &mut Mapping) {
    let mut kept = Vec::new();
    if let Some(listeners) = config.get_mut("listeners").and_then(Value::as_sequence_mut) {
        for listener in listeners.iter_mut().filter_map(Value::as_mapping_mut) {
            let on_the_loopback = listener.get("listen").and_then(Value::as_str).is_some_and(|host| {
                listens_on_loopback_only(host.trim().trim_start_matches('[').trim_end_matches(']'))
            });
            if !on_the_loopback {
                listener.insert(Value::from("listen"), Value::from("127.0.0.1"));
                kept.push("listeners");
            }
        }
    }
    let tuic = config
        .get("tuic-server")
        .and_then(Value::as_mapping)
        .map(|server| server.get("listen").and_then(Value::as_str).and_then(on_the_loopback));
    match tuic {
        Some(Some(listen)) => {
            if let Some(server) = config.get_mut("tuic-server").and_then(Value::as_mapping_mut)
                && server.get("listen").and_then(Value::as_str) != Some(listen.as_str())
            {
                server.insert(Value::from("listen"), Value::from(listen));
                kept.push("tuic-server");
            }
        }
        Some(None) => {
            config.remove("tuic-server");
            kept.push("tuic-server");
        }
        None => {}
    }
    for key in ["ss-config", "vmess-config"] {
        let Some(link) = config
            .get(key)
            .and_then(Value::as_str)
            .filter(|link| !link.trim().is_empty())
        else {
            continue;
        };
        let narrowed = link
            .rsplit_once('@')
            .and_then(|(server, listen)| Some(format!("{server}@{}", on_the_loopback(listen)?)));
        match narrowed {
            Some(narrowed) if narrowed == link => {}
            Some(narrowed) => {
                config.insert(Value::from(key), Value::from(narrowed));
                kept.push(key);
            }
            None => {
                config.remove(key);
                kept.push(key);
            }
        }
    }
    kept.dedup();
    if !kept.is_empty() {
        logging!(
            warn,
            Type::Config,
            "{} would face the whole network while sharing is off; keeping them on the loopback",
            kept.join(", ")
        );
    }
}

fn apply_lan_sharing(mut config: Mapping, decision: LanSharing) -> Mapping {
    match decision {
        LanSharing::Off | LanSharing::Unreadable(_) => {
            config.insert(Value::from("allow-lan"), Value::from(false));
            config.remove("lan-allowed-ips");
            config.remove("lan-disallowed-ips");
            config.remove("bind-address");
            keep_the_inbounds_on_the_loopback(&mut config);
        }
        LanSharing::On { allowed, disallowed } => {
            config.insert(Value::from("allow-lan"), Value::from(true));
            // Слушатель — всегда на всех интерфейсах: ядро ставит его ровно на
            // `bind-address` (`genAddr`), и любой конкретный адрес — петля или
            // адрес одной сети — отрезает приложение от собственного прокси на
            // 127.0.0.1, а список разрешённых и так решает, кого пускать.
            config.insert(Value::from("bind-address"), Value::from("*"));
            put_list(&mut config, "lan-allowed-ips", allowed);
            put_list(&mut config, "lan-disallowed-ips", disallowed);
        }
    }
    config
}

fn ensure_store_selected(mut config: Mapping) -> Mapping {
    let key = Value::from("profile");
    match config.get_mut(&key) {
        Some(Value::Mapping(profile)) => {
            profile.insert(Value::from("store-selected"), Value::from(true));
            profile.insert(Value::from("store-fake-ip"), Value::from(true));
        }
        _ => {
            let mut profile = Mapping::new();
            profile.insert(Value::from("store-selected"), Value::from(true));
            profile.insert(Value::from("store-fake-ip"), Value::from(true));
            config.insert(key, Value::from(profile));
        }
    }
    config
}

async fn process_profile_items(
    mut config: Mapping,
    merge_item: ChainItem,
    script_item: ChainItem,
    profile_name: &String,
) -> Mapping {
    if let ChainType::Merge(merge) = merge_item.data {
        config = use_merge(&merge, config);
    }

    if let ChainType::Script(script) = script_item.data {
        config = run_script(script, config, profile_name).await;
    }

    config
}

const SUBSCRIPTION_DECIDES: &[&str] = &["ipv6"];

const LADDER_DEFAULTS: &[(&str, &str)] = &[
    ("log-level", "info"),
    ("unified-delay", "true"),
    // clod:port-ladder — умолчание ядра для порта. Подставляется, только если
    // ключа нет ни у нас, ни в подписке.
    ("mixed-port", "7897"),
];

/// clod:ladder — значение не того типа не должно перекрывать подписку.
///
/// Страница настроек такое значение и так показывает как «как в подписке»
/// (`read_ladder` не может его прочитать), а в собранный конфиг оно раньше
/// попадало как есть: подписка молча игнорировалась, а ядро получало строку
/// там, где ждало логическое значение.
fn ladder_value_is_usable(key: &str, value: &Value) -> bool {
    match key {
        "log-level" => value.as_str().is_some(),
        "unified-delay" => value.as_bool().is_some(),
        "mixed-port" => value.as_u64().is_some_and(|port| (1..=65535).contains(&port)),
        _ => true,
    }
}

fn ladder_default_value(default: &str) -> Value {
    match default {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        other => other
            .parse::<u64>()
            .map_or_else(|_| Value::String(other.to_owned()), Value::from),
    }
}

pub(crate) fn fill_the_ladder_defaults(config: &mut Mapping) {
    for (key, default) in LADDER_DEFAULTS {
        if config.contains_key(*key) {
            continue;
        }
        config.insert((*key).into(), ladder_default_value(default));
    }
}

const MODES: [&str; 3] = ["rule", "global", "direct"];

fn mode_choice_of(item: &PrfItem) -> Option<String> {
    if item.lock_mode == Some(true) {
        None
    } else {
        item.mode_choice.clone()
    }
}

fn known_mode(value: Option<&str>) -> Option<&'static str> {
    let value = value?.to_ascii_lowercase();
    MODES.into_iter().find(|mode| *mode == value)
}

fn decide_mode(subscription: &Mapping, choice: Option<&str>) -> Value {
    let mode = known_mode(choice)
        .or_else(|| known_mode(subscription.get("mode").and_then(Value::as_str)))
        .unwrap_or("rule");
    Value::from(mode)
}

fn subscription_or_app(subscription: &Mapping, key: &str, app_value: &Value) -> Value {
    subscription.get(key).cloned().unwrap_or_else(|| app_value.clone())
}

fn merge_default_config(
    mut config: Mapping,
    clash_config: Mapping,
    socks_enabled: bool,
    http_enabled: bool,
    tun_overrides: &TunOverrides,
    #[cfg(not(target_os = "windows"))] redir_enabled: bool,
    #[cfg(target_os = "linux")] tproxy_enabled: bool,
) -> Mapping {
    for (key, value) in clash_config.into_iter() {
        if key.as_str() == Some("tun") {
            let mut tun = config.get_mut("tun").map_or_else(Mapping::new, |val| {
                val.as_mapping().cloned().unwrap_or_else(Mapping::new)
            });
            let patch_tun = value.as_mapping().cloned().unwrap_or_else(Mapping::new);
            ladder_tun(&mut tun, patch_tun, tun_overrides);
            config.insert("tun".into(), tun.into());
        } else {
            if let Some(name) = key.as_str().filter(|name| SUBSCRIPTION_DECIDES.contains(name)) {
                let decided = subscription_or_app(&config, name, &value);
                config.insert(key, decided);
                continue;
            }
            if let Some(name) = key
                .as_str()
                .filter(|name| LADDER_DEFAULTS.iter().any(|(ladder, _)| ladder == name))
                && !ladder_value_is_usable(name, &value)
            {
                logging!(
                    warn,
                    Type::Config,
                    "{name} in the core config is not of the expected type ({value:?}); \
                     the subscription value is kept instead"
                );
                continue;
            }
            if key.as_str() == Some("socks-port") && !socks_enabled {
                config.remove("socks-port");
                continue;
            }
            if key.as_str() == Some("port") && !http_enabled {
                config.remove("port");
                continue;
            }
            #[cfg(target_os = "windows")]
            {
                if key.as_str() == Some("redir-port") {
                    continue;
                }
            }
            #[cfg(not(target_os = "windows"))]
            {
                if key.as_str() == Some("redir-port") && !redir_enabled {
                    config.remove("redir-port");
                    continue;
                }
            }
            #[cfg(target_os = "linux")]
            {
                if key.as_str() == Some("tproxy-port") && !tproxy_enabled {
                    config.remove("tproxy-port");
                    continue;
                }
            }
            #[cfg(not(target_os = "linux"))]
            {
                if key.as_str() == Some("tproxy-port") {
                    config.remove("tproxy-port");
                    continue;
                }
            }
            config.insert(key, value);
        }
    }

    drop_an_unusable_subscription_port(&mut config);
    fill_the_ladder_defaults(&mut config);
    config
}

fn a_usable_subscription_port(value: &Value) -> bool {
    value
        .as_u64()
        .filter(|port| (1..=65535).contains(port))
        .and_then(|port| u16::try_from(port).ok())
        .is_some_and(|port| port != crate::config::IVerge::get_singleton_port())
}

/// clod:port-ladder — порт из подписки идёт в ядро как есть, поэтому его нужно
/// проверить здесь: наш собственный `ladder_value_is_usable` смотрит только на
/// наше значение. Ядро принимает `0` (слушатель просто не поднимается), обрезает
/// число до двух байт и падает на строке, а системный прокси всё это время
/// указывает на порт, которого нет. Негодное значение выбрасываем — дальше
/// подставится умолчание лесенки.
fn drop_an_unusable_subscription_port(config: &mut Mapping) {
    let Some(value) = config.get("mixed-port") else {
        return;
    };
    if a_usable_subscription_port(value) {
        return;
    }
    logging!(
        warn,
        Type::Config,
        "the subscription asks for mixed-port {value:?}, which cannot be used; falling back to the default"
    );
    config.remove("mixed-port");
}

async fn apply_builtin_scripts(mut config: Mapping, enable_builtin: bool) -> Mapping {
    if enable_builtin {
        let item = ChainItem::builtin();
        logging!(debug, Type::Core, "run builtin script {}", item.uid);
        if let ChainType::Script(script) = item.data {
            match use_script(script, config.clone(), String::from("")).await {
                Ok(res_config) => {
                    config = res_config;
                }
                Err(err) => {
                    logging!(error, Type::Core, "builtin script error `{err}`");
                }
            }
        }
    }

    config
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct SentinelReport {
    pub remarks: Vec<String>,
    pub only_sentinels: bool,
    pub partially_dropped: bool,
    pub dropped_total: usize,
}

const MAX_REPORTED_REMARKS: usize = 4;

pub async fn sentinel_report() -> SentinelReport {
    crate::config::Config::runtime()
        .await
        .data_arc()
        .sentinel_report
        .clone()
}

pub async fn server_descriptions() -> HashMap<String, String> {
    server_descriptions_of(&Config::runtime().await)
}

fn server_descriptions_of(runtime: &Draft<IRuntime>) -> HashMap<String, String> {
    runtime
        .data_arc()
        .config
        .as_ref()
        .map(collect_server_descriptions)
        .unwrap_or_default()
}

fn collect_server_descriptions(config: &Mapping) -> HashMap<String, String> {
    const KEYS: [&str; 3] = ["serverDescription", "server_description", "server-description"];

    let mut descriptions = HashMap::new();
    let Some(Value::Sequence(proxies)) = config.get("proxies") else {
        return descriptions;
    };

    for proxy in proxies {
        let Some(proxy) = proxy.as_mapping() else {
            continue;
        };
        let Some(name) = proxy.get("name").and_then(Value::as_str) else {
            continue;
        };
        let description = KEYS
            .iter()
            .find_map(|key| proxy.get(*key).and_then(Value::as_str))
            .map(str::trim)
            .filter(|text| !text.is_empty());
        if let Some(description) = description {
            descriptions.insert(String::from(name), String::from(description));
        }
    }

    descriptions
}

const SERVERLESS_TYPES: &[&str] = &["direct", "reject", "reject-drop", "pass", "dns"];

fn is_serverless_proxy(proxy: &Mapping) -> bool {
    proxy
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|kind| SERVERLESS_TYPES.contains(&kind.trim().to_ascii_lowercase().as_str()))
}

pub(crate) fn is_sentinel_proxy(proxy: &Mapping) -> bool {
    const NIL_UUID: &str = "00000000-0000-0000-0000-000000000000";

    if is_serverless_proxy(proxy) {
        return false;
    }

    let unspecified_host = proxy
        .get("server")
        .map(|value| match value {
            Value::String(host) => {
                matches!(host.trim(), "" | "0.0.0.0" | "::" | "[::]" | "0:0:0:0:0:0:0:0")
            }
            Value::Null => true,
            _ => false,
        })
        .unwrap_or(false);

    let dead_port = proxy
        .get("port")
        .map(|value| match value {
            Value::Number(port) => port.as_u64().map(|port| port <= 1).unwrap_or(true),
            Value::String(port) => port.trim().parse::<u64>().map(|port| port <= 1).unwrap_or(true),
            _ => true,
        })
        .unwrap_or(false);

    let nil_uuid = proxy
        .get("uuid")
        .and_then(Value::as_str)
        .map(|uuid| uuid.trim().eq_ignore_ascii_case(NIL_UUID))
        .unwrap_or(false);

    unspecified_host || nil_uuid || (dead_port && missing_credentials(proxy))
}

fn missing_credentials(proxy: &Mapping) -> bool {
    ["uuid", "password", "psk", "private-key", "auth", "auth-str", "token"]
        .iter()
        .all(|key| {
            proxy
                .get(*key)
                .and_then(Value::as_str)
                .is_none_or(|value| value.trim().is_empty())
        })
}

fn group_fills_at_runtime(group: &Mapping, providers: &HashSet<String>) -> bool {
    let flag = |key: &str| matches!(group.get(key), Some(Value::Bool(true)));

    if flag("include-all") || flag("include-all-proxies") {
        return true;
    }
    if flag("include-all-providers") && !providers.is_empty() {
        return true;
    }

    group.get("use").and_then(Value::as_sequence).is_some_and(|names| {
        names
            .iter()
            .filter_map(Value::as_str)
            .any(|name| providers.contains(name))
    })
}

fn provider_names(config: &Mapping, only_from_the_network: bool) -> HashSet<String> {
    config
        .get("proxy-providers")
        .and_then(Value::as_mapping)
        .map(|map| {
            map.iter()
                .filter(|(_, provider)| {
                    !only_from_the_network
                        || provider
                            .as_mapping()
                            .and_then(|provider| provider.get("type"))
                            .and_then(Value::as_str)
                            .is_some_and(|kind| kind.eq_ignore_ascii_case("http"))
                })
                .filter_map(|(name, _)| name.as_str())
                .map(Into::into)
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Rejections {
    emptied: HashSet<String>,
    waiting: HashSet<String>,
}

impl Rejections {
    fn for_section(&self, section: &str) -> HashSet<String> {
        let mut groups = self.emptied.clone();
        if section == "proxy-providers" {
            groups.extend(self.waiting.iter().cloned());
        }
        groups
    }
}

fn backfill_empty_groups(mut config: Mapping) -> (Mapping, Rejections) {
    let providers = provider_names(&config, false);
    let network_providers = provider_names(&config, true);
    let mut rejected = Rejections::default();

    if let Some(Value::Sequence(groups)) = config.get_mut("proxy-groups") {
        for group in groups {
            let Some(group_map) = group.as_mapping_mut() else {
                continue;
            };

            let has_members = group_map
                .get("proxies")
                .and_then(Value::as_sequence)
                .is_some_and(|items| !items.is_empty());

            let fed_by_a_provider = group_fills_at_runtime(group_map, &providers);
            if group_fills_at_runtime(group_map, &network_providers) {
                // clod:Э11-09 — такая группа наполнится, когда ядро дотянет провайдера,
                // и пустой её мы не считаем. Но пока провайдер тянется из сети, группа
                // пуста, и ядро подставляет вместо неё встроенную заглушку — а та по
                // умолчанию `COMPATIBLE`, то есть прямое соединение. Трафик группы
                // молча уходил мимо туннеля. Говорим ядру подставлять `REJECT`:
                // видимый отказ лучше тихого директа. Шаблон подписки при этом не
                // трогается — правится уже собранный конфиг, тут же, где и остальное.
                let ours = group_map.get("empty-fallback").is_none();
                group_map
                    .entry(Value::from("empty-fallback"))
                    .or_insert_with(|| Value::from("REJECT"));

                // Пока группа не наполнилась, она отвергает — в том числе и загрузку
                // того самого провайдера, если провайдер ходит через неё. Такую
                // привязку снимаем ниже, вместе с привязками к пустым группам:
                // иначе получился бы замкнутый круг «группа ждёт провайдера, а
                // провайдер не грузится, потому что группа отвергает».
                if ours && let Some(name) = group_map.get("name").and_then(Value::as_str) {
                    rejected.waiting.insert(name.into());
                }
                continue;
            }

            if has_members || fed_by_a_provider {
                continue;
            }

            group_map.insert(Value::from("proxies"), Value::Sequence(vec![Value::from("REJECT")]));
            if let Some(name) = group_map.get("name").and_then(Value::as_str) {
                rejected.emptied.insert(name.into());
            }
        }
    }

    (config, rejected)
}

struct GroupOutlets {
    picks_the_first: bool,
    members: Vec<String>,
}

fn group_outlets(config: &Mapping) -> HashMap<String, GroupOutlets> {
    config
        .get("proxy-groups")
        .and_then(Value::as_sequence)
        .map(|groups| {
            groups
                .iter()
                .filter_map(|group| {
                    let group = group.as_mapping()?;
                    let name = group.get("name").and_then(Value::as_str)?;
                    let picks_the_first = group
                        .get("type")
                        .and_then(Value::as_str)
                        .is_none_or(|kind| kind.trim().eq_ignore_ascii_case("select"));
                    let members = group
                        .get("proxies")
                        .and_then(Value::as_sequence)
                        .map(|items| items.iter().filter_map(Value::as_str).map(Into::into).collect())
                        .unwrap_or_default();
                    Some((
                        name.into(),
                        GroupOutlets {
                            picks_the_first,
                            members,
                        },
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn walks_into_rejection<'a>(
    name: &'a str,
    outlets: &'a HashMap<String, GroupOutlets>,
    rejected: &HashSet<String>,
    visited: &mut HashSet<&'a str>,
) -> bool {
    if rejected.contains(name) || matches!(name, "REJECT" | "REJECT-DROP") {
        return true;
    }
    let Some(outlet) = outlets.get(name) else {
        return false;
    };
    if !visited.insert(name) {
        return false;
    }
    if outlet.picks_the_first {
        return outlet
            .members
            .first()
            .is_some_and(|first| walks_into_rejection(first, outlets, rejected, visited));
    }
    !outlet.members.is_empty()
        && outlet
            .members
            .iter()
            .all(|member| walks_into_rejection(member, outlets, rejected, visited))
}

fn resolves_to_rejection(start: &str, outlets: &HashMap<String, GroupOutlets>, rejected: &HashSet<String>) -> bool {
    walks_into_rejection(start, outlets, rejected, &mut HashSet::new())
}

fn unpin_providers_from_rejection(mut config: Mapping, rejected: &Rejections) -> Mapping {
    if rejected.emptied.is_empty() && rejected.waiting.is_empty() {
        return config;
    }

    let outlets = group_outlets(&config);

    for section in ["rule-providers", "proxy-providers"] {
        let rejected = rejected.for_section(section);
        if rejected.is_empty() {
            continue;
        }
        let Some(Value::Mapping(providers)) = config.get_mut(section) else {
            continue;
        };
        for provider in providers.values_mut() {
            let Some(provider) = provider.as_mapping_mut() else {
                continue;
            };
            let pinned = provider
                .get("proxy")
                .and_then(Value::as_str)
                .is_some_and(|name| resolves_to_rejection(name, &outlets, &rejected));
            if pinned {
                provider.remove("proxy");
            }
        }
    }

    config
}

fn retain_live_proxies(
    proxies: &mut Vec<Value>,
    dropped: &mut HashSet<String>,
    already_reported: &HashSet<String>,
    remarks: &mut Vec<String>,
) -> usize {
    let mut removed = 0;
    proxies.retain(|item| {
        let Some(proxy) = item.as_mapping() else {
            return true;
        };
        if !is_sentinel_proxy(proxy) {
            return true;
        }
        removed += 1;
        if let Some(name) = proxy.get("name").and_then(Value::as_str)
            && dropped.insert(name.into())
            && !already_reported.contains(name)
        {
            remarks.push(name.into());
        }
        false
    });
    removed
}

fn is_live_proxy(item: &Value) -> bool {
    item.as_mapping()
        .is_none_or(|proxy| !is_serverless_proxy(proxy) && !is_sentinel_proxy(proxy))
}

fn live_proxy_count(proxies: Option<&Value>) -> usize {
    proxies
        .and_then(Value::as_sequence)
        .map_or(0, |items| items.iter().filter(|item| is_live_proxy(item)).count())
}

fn inline_provider_live_count(config: &Mapping) -> usize {
    config
        .get("proxy-providers")
        .and_then(Value::as_mapping)
        .map_or(0, |providers| {
            providers
                .values()
                .map(|provider| live_proxy_count(provider.as_mapping().and_then(|map| map.get("payload"))))
                .sum()
        })
}

fn has_opaque_provider(config: &Mapping) -> bool {
    config
        .get("proxy-providers")
        .and_then(Value::as_mapping)
        .is_some_and(|providers| {
            providers.values().any(|provider| {
                provider
                    .as_mapping()
                    .and_then(|map| map.get("type"))
                    .and_then(Value::as_str)
                    .is_none_or(|kind| !kind.trim().eq_ignore_ascii_case("inline"))
            })
        })
}

fn filter_sentinel_proxies(mut config: Mapping) -> (Mapping, SentinelReport) {
    let mut dropped: HashSet<String> = HashSet::new();
    let mut provider_dropped: HashSet<String> = HashSet::new();
    let mut remarks: Vec<String> = Vec::new();
    let mut dropped_total = 0;

    if let Some(Value::Sequence(proxies)) = config.get_mut("proxies") {
        dropped_total += retain_live_proxies(proxies, &mut dropped, &provider_dropped, &mut remarks);
    }

    if let Some(Value::Mapping(providers)) = config.get_mut("proxy-providers") {
        for provider in providers.values_mut() {
            let Some(Value::Sequence(payload)) = provider.as_mapping_mut().and_then(|map| map.get_mut("payload"))
            else {
                continue;
            };
            let keeps_a_node = payload
                .iter()
                .any(|item| item.as_mapping().is_none_or(|proxy| !is_sentinel_proxy(proxy)));
            if !keeps_a_node {
                continue;
            }
            dropped_total += retain_live_proxies(payload, &mut provider_dropped, &dropped, &mut remarks);
        }
    }

    let survivors = live_proxy_count(config.get("proxies")) + inline_provider_live_count(&config);
    let only_sentinels = survivors == 0 && !has_opaque_provider(&config);
    let report = SentinelReport {
        remarks: remarks.into_iter().take(MAX_REPORTED_REMARKS).collect(),
        only_sentinels,
        partially_dropped: dropped_total > 0 && !only_sentinels,
        dropped_total,
    };

    if dropped_total > 0 {
        logging!(
            info,
            Type::Core,
            "drop {} sentinel proxies from the subscription",
            dropped_total
        );
    }

    if !dropped.is_empty() {
        forget_the_dropped_proxies(&mut config, &dropped);
    }

    (config, report)
}

/// Убрать вырезанные заглушки отовсюду, где ядро ищет узел по имени, иначе оно
/// отвергнет конфиг целиком. Из групп имя просто уходит (опустевшую группу
/// дозаполнит `backfill_empty_groups`); правила, подправила, `dialer-proxy` и
/// `tunnels` получают `REJECT` — то же, что трафику давала заглушка, и не тихий
/// директ. Сверка — с точным множеством вырезанных имён: имена наборов правил
/// и подправил узлами не являются.
fn forget_the_dropped_proxies(config: &mut Mapping, dropped: &HashSet<String>) {
    for (key, value) in config.iter_mut() {
        match key.as_str() {
            Some("proxy-groups") => {
                for group in value.as_sequence_mut().into_iter().flatten() {
                    if let Some(Value::Sequence(items)) = group.get_mut("proxies") {
                        items.retain(|item| item.as_str().is_none_or(|name| !dropped.contains(name)));
                    }
                }
            }
            Some("rules") => reject_the_rule_targets(value, dropped),
            Some("sub-rules") => {
                for rules in value.as_mapping_mut().into_iter().flat_map(Mapping::values_mut) {
                    reject_the_rule_targets(rules, dropped);
                }
            }
            Some("proxies") => reject_the_dialers(value, dropped),
            Some("proxy-providers") => {
                for provider in value.as_mapping_mut().into_iter().flat_map(Mapping::values_mut) {
                    if let Some(overridden) = provider.get_mut("override") {
                        reject_if_dropped(overridden.get_mut("dialer-proxy"), dropped);
                    }
                    if let Some(payload) = provider.get_mut("payload") {
                        reject_the_dialers(payload, dropped);
                    }
                }
            }
            Some("tunnels") => {
                for tunnel in value.as_sequence_mut().into_iter().flatten() {
                    match tunnel {
                        Value::Mapping(tunnel) => reject_if_dropped(tunnel.get_mut("proxy"), dropped),
                        tunnel => reject_the_field(tunnel, |_| Some(3), dropped),
                    }
                }
            }
            _ => {}
        }
    }
}

fn reject_the_rule_targets(rules: &mut Value, dropped: &HashSet<String>) {
    for rule in rules.as_sequence_mut().into_iter().flatten() {
        reject_the_field(rule, rule_target_field, dropped);
    }
}

fn reject_the_dialers(proxies: &mut Value, dropped: &HashSet<String>) {
    for proxy in proxies.as_sequence_mut().into_iter().flatten() {
        reject_if_dropped(proxy.get_mut("dialer-proxy"), dropped);
    }
}

fn reject_if_dropped(value: Option<&mut Value>, dropped: &HashSet<String>) {
    if let Some(value) = value
        && value.as_str().is_some_and(|name| dropped.contains(name))
    {
        *value = Value::from("REJECT");
    }
}

/// Строка через запятую (правило, туннель строкой), у которой поле с именем
/// узла — вырезанная заглушка: на её место встаёт `REJECT`.
fn reject_the_field(value: &mut Value, at: fn(&[&str]) -> Option<usize>, dropped: &HashSet<String>) {
    let rewritten = value.as_str().and_then(|text| {
        let mut fields: Vec<&str> = text.split(',').collect();
        let field = at(&fields)
            .and_then(|at| fields.get_mut(at))
            .filter(|field| dropped.contains(field.trim()))?;
        *field = "REJECT";
        Some(fields.join(","))
    });
    if let Some(rewritten) = rewritten {
        *value = Value::from(rewritten);
    }
}

/// Поле правила, где ядро ждёт узел или группу: из двух полей — второе; у
/// логических и regex-правил — последнее (в их условии бывают запятые); у
/// остальных — третье. `SUB-RULE` ведёт в подправило, а не в узел.
fn rule_target_field(fields: &[&str]) -> Option<usize> {
    let kind = fields.first()?.trim().to_ascii_uppercase();
    match (kind.as_str(), fields.len()) {
        ("SUB-RULE", _) | (_, 0 | 1) => None,
        (_, 2) => Some(1),
        ("AND" | "OR" | "NOT" | "DOMAIN-REGEX" | "PROCESS-NAME-REGEX" | "PROCESS-PATH-REGEX", count) => Some(count - 1),
        _ => Some(2),
    }
}

fn cleanup_proxy_groups(mut config: Mapping) -> Mapping {
    let proxy_names = config
        .get("proxies")
        .and_then(|v| v.as_sequence())
        .map(|seq| {
            seq.iter()
                .filter_map(|item| match item {
                    Value::Mapping(map) => map
                        .get("name")
                        .and_then(Value::as_str)
                        .map(|name| name.to_owned().into()),
                    Value::String(name) => Some(name.to_owned().into()),
                    _ => None,
                })
                .collect::<HashSet<String>>()
        })
        .unwrap_or_default();

    let group_names = config
        .get("proxy-groups")
        .and_then(|v| v.as_sequence())
        .map(|seq| {
            seq.iter()
                .filter_map(|item| {
                    item.as_mapping()
                        .and_then(|map| map.get("name"))
                        .and_then(Value::as_str)
                        .map(std::convert::Into::into)
                })
                .collect::<HashSet<String>>()
        })
        .unwrap_or_default();

    let provider_names = config
        .get("proxy-providers")
        .and_then(Value::as_mapping)
        .map(|map| {
            map.keys()
                .filter_map(Value::as_str)
                .map(std::convert::Into::into)
                .collect::<HashSet<String>>()
        })
        .unwrap_or_default();

    let mut allowed_names = proxy_names;
    allowed_names.extend(group_names);
    allowed_names.extend(provider_names.iter().cloned());

    if let Some(Value::Sequence(groups)) = config.get_mut("proxy-groups") {
        for group in groups {
            if let Some(group_map) = group.as_mapping_mut() {
                let mut has_valid_provider = false;

                if let Some(Value::Sequence(uses)) = group_map.get_mut("use") {
                    uses.retain(|provider| match provider {
                        Value::String(name) => {
                            let exists = provider_names.contains(name.as_str());
                            has_valid_provider = has_valid_provider || exists;
                            exists
                        }
                        _ => false,
                    });
                }

                if let Some(Value::Sequence(proxies)) = group_map.get_mut("proxies") {
                    proxies.retain(|proxy| match proxy {
                        Value::String(name) => {
                            allowed_names.contains(name.as_str())
                                || constants::policies::may_stand_in_a_group(name)
                                || has_valid_provider
                        }
                        _ => true,
                    });
                }
            }
        }
    }

    config
}

fn ensure_fake_ip_range6(dns: &mut Mapping) {
    use serde_yaml_ng::Value;

    let ipv6_enabled = dns.get("ipv6").and_then(|v| v.as_bool()).unwrap_or(false);
    let is_fake_ip = dns
        .get("enhanced-mode")
        .and_then(|v| v.as_str())
        .map(|m| m == "fake-ip")
        .unwrap_or(true);

    let range6_missing = dns
        .get("fake-ip-range6")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().is_empty())
        .unwrap_or(true);

    if ipv6_enabled && is_fake_ip && range6_missing {
        dns.insert(Value::from("fake-ip-range6"), Value::from("2001:2::0/64"));
    }
}

/// Разобрать `listen` вида `host:port`, `:port`, `[::1]:port`.
///
/// Возвращает хост (может быть пустым) и порт. Порт обязателен: без него ядро
/// сокет не поднимает, и такое значение нам чинить нечего.
fn split_listen(text: &str) -> Option<(&str, u16)> {
    let (host, port) = text.trim().rsplit_once(':')?;
    let port: u16 = port.trim().parse().ok()?;
    Some((host.trim().trim_start_matches('[').trim_end_matches(']'), port))
}

/// Слушает ли этот адрес только петлю.
fn listens_on_loopback_only(host: &str) -> bool {
    match host {
        "" | "*" | "0.0.0.0" | "::" => false,
        "localhost" => true,
        other => other.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback()),
    }
}

/// clod:dns-listen — держать `dns.listen` в петле, пока раздачу не открыл человек.
///
/// Ключ поднимает отдельный DNS-сервер и, в отличие от прочих входов, НЕ
/// подчиняется `allow-lan`: `:53` из подписки или из старого файла страницы DNS
/// делает машину открытым резолвером для соседей по сети, причём под службой —
/// от системной учётной записи. Раздача включается одним осознанным тумблером,
/// поэтому, пока она не открыта по слову человека (`shares_with_the_lan`), адрес
/// прижимается к `127.0.0.1`, а значение, которое не разбирается, удаляется
/// целиком: сокет лучше не открыть вовсе, чем открыть непонятно куда.
fn clamp_dns_listen(config: &mut Mapping, shares_with_the_lan: bool) {
    let Some(dns) = config.get_mut("dns").and_then(Value::as_mapping_mut) else {
        return;
    };
    let Some(listen) = dns.get("listen") else {
        return;
    };

    let Some(text) = listen.as_str().map(str::trim).filter(|text| !text.is_empty()) else {
        if listen.is_null() || listen.as_str().is_some_and(|text| text.trim().is_empty()) {
            // Пусто — сокет не поднимается, это нормальное значение.
            return;
        }
        logging!(
            warn,
            Type::Config,
            "dns.listen is not an address ({listen:?}); the DNS server is left switched off"
        );
        dns.remove("listen");
        return;
    };

    let Some((host, port)) = split_listen(text) else {
        logging!(
            warn,
            Type::Config,
            "dns.listen {text:?} cannot be read as an address; the DNS server is left switched off"
        );
        dns.remove("listen");
        return;
    };

    if shares_with_the_lan || listens_on_loopback_only(host) {
        return;
    }

    logging!(
        warn,
        Type::Config,
        "dns.listen {text:?} would answer the whole network while sharing is off; keeping it on the loopback"
    );
    dns.insert("listen".into(), Value::String(format!("127.0.0.1:{port}")));
}

/// Наложить страницу DNS этой подписки поверх её блока. Возвращает страницу,
/// если она легла, — те же ключи потом возвращаются после цепочек.
///
/// clod:dns-page-diff — страница хранит только отличия от подписки; файла нет
/// или он пуст — блок целиком за подпиской. Старый файл-копия при первом
/// чтении с диска сводится к отличиям и переписывается: иначе он продолжал бы
/// подменять подписке всё, включая то, что человек не трогал. Отличия
/// считаются от блока подписки ДО формовки под TUN (`base`) и от него же ПОСЛЕ
/// неё (`shaped`): что формовка ставит сама, выбором человека не считается.
///
/// `candidate` — страница из редактора: собирается вместо файла и независимо
/// от тумблера, файл не читается и не переписывается.
async fn apply_dns_settings(
    mut config: Mapping,
    enable_dns_settings: bool,
    profile_uid: &str,
    may_rewrite_a_legacy_page: bool,
    base: &dns_page::Base,
    candidate: Option<&dns_page::Page>,
) -> (Mapping, Option<dns_page::Page>) {
    let page = match candidate {
        Some(candidate) => candidate.clone(),
        None => {
            if !enable_dns_settings {
                return (config, None);
            }
            let Ok(dns_path) = dirs::dns_page_path(profile_uid) else {
                return (config, None);
            };
            match read_dns_page(&dns_path, may_rewrite_a_legacy_page, base, &config).await {
                Some(page) => page,
                None => return (config, None),
            }
        }
    };

    page.lay_over(&mut config);
    if let Some(dns) = config.get_mut("dns").and_then(Value::as_mapping_mut) {
        ensure_fake_ip_range6(dns);
    }
    if page.is_empty() {
        return (config, None);
    }
    logging!(info, Type::Core, "apply the DNS page of {profile_uid}");
    (config, Some(page))
}

/// Страница из редактора — только для той подписки, чья она: подписка могла
/// смениться, пока страница ждала сборки.
fn the_dns_page_candidate<'a>(
    candidate: Option<&'a (String, dns_page::Page)>,
    profile_uid: &str,
) -> Result<Option<&'a dns_page::Page>> {
    match candidate {
        Some((uid, _)) if uid != profile_uid => {
            anyhow::bail!("{}", clash_verge_i18n::t!("dns.subscriptionChanged"))
        }
        Some((_, page)) => Ok(Some(page)),
        None => Ok(None),
    }
}

/// Блок подписки после формовки под TUN — как если бы TUN был включён: копия
/// могла быть снята под ним, а сводиться при выключенном. `enable` формовке не
/// отдаётся: без TUN умолчание ядра — выключено, и копия, включавшая DNS,
/// должна включать его и дальше. Формовке нужны только `dns` и `ipv6`, блоку —
/// `dns` и `hosts`: весь конфиг для этого не копируется.
fn shaped_for_tun(config: &Mapping) -> dns_page::Base {
    let mut part = Mapping::new();
    for key in ["dns", "hosts", "ipv6"] {
        if let Some(value) = config.get(key) {
            part.insert(Value::from(key), value.clone());
        }
    }
    let mut shaped = dns_page::Base::of(&ensure_dns_for_tun(part, true));
    shaped.dns.remove("enable");
    shaped
}

/// Прочитать страницу с диска; старую копию свести к отличиям и переписать
/// (комментарии человека переносятся в шапку). Файла нет — пустая страница:
/// при включённом тумблере она есть у каждой подписки, пусть и без отличий.
/// Не читается или не разбирается — блок целиком за подпиской.
async fn read_dns_page(
    dns_path: &std::path::Path,
    may_rewrite_a_legacy_page: bool,
    base: &dns_page::Base,
    config: &Mapping,
) -> Option<dns_page::Page> {
    let raw = match fs::read_to_string(dns_path).await {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Some(dns_page::Page::default()),
        Err(err) => {
            logging!(
                warn,
                Type::Core,
                "страница DNS {dns_path:?} не читается ({err}), блок DNS остаётся за подпиской"
            );
            return None;
        }
    };
    let Some(mut page) = dns_page::Page::parse(&raw) else {
        logging!(
            warn,
            Type::Core,
            "страница DNS {dns_path:?} не разбирается, блок DNS остаётся за подпиской"
        );
        return None;
    };
    // Старая копия сводится к отличиям от ТОЙ подписки, с которой снята, — то
    // есть с файла на диске; против кандидата обновления её сверять нельзя:
    // всё, что провайдер поменял, стало бы «выбором человека».
    if !dns_page::is_a_diff_page(&raw) && may_rewrite_a_legacy_page {
        page = page.differences_from(base).differences_from(&shaped_for_tun(config));
        let header = dns_page::header_keeping_the_comments(&raw);
        match help::save_yaml(dns_path, &page.to_file(), Some(&header)).await {
            Ok(()) => logging!(
                info,
                Type::Core,
                "страница DNS {dns_path:?} сведена к отличиям от подписки"
            ),
            Err(err) => logging!(
                warn,
                Type::Core,
                "страница DNS {dns_path:?}: не переписать к отличиям: {err}"
            ),
        }
    }
    Some(page)
}

/// clod:dns-page-diff — ссылка страницы на набор правил, которого в подписке
/// больше нет (`rule-set:` в политике серверов или фильтре fake-ip), валила бы
/// весь конфиг — и каждое обновление подписки отвергалось бы ядром. Такой ключ
/// целиком возвращается подписке; человеку об этом говорит уведомление об
/// отброшенных ключах. Наборы правил в конфиге объявлены все, так что сверка
/// точна (в отличие от узлов из провайдеров).
fn drop_the_rule_sets_the_subscription_lost(
    mut page: dns_page::Page,
    config: &Mapping,
) -> (dns_page::Page, Vec<String>) {
    let declared: HashSet<&str> = config
        .get("rule-providers")
        .and_then(Value::as_mapping)
        .map(|providers| providers.keys().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let dropped: Vec<String> = page
        .drop_entries_referring_to_missing_rule_sets(|name| declared.contains(name))
        .into_iter()
        .map(String::from)
        .collect();
    if !dropped.is_empty() {
        logging!(
            warn,
            Type::Core,
            "страница DNS ссылается на наборы правил, которых в подписке нет; записи убраны: {}",
            dropped.join(", ")
        );
    }
    (page, dropped)
}

pub async fn enhance(sources: &Resolved) -> Result<IRuntime> {
    let cfg_vals = get_config_values(sources);
    let ConfigValues {
        mut clash_config,
        enable_tun,
        enable_builtin,
        socks_enabled,
        http_enabled,
        enable_dns_settings,
        lan_sharing_declined,
        tun_overrides,
        #[cfg(target_os = "macos")]
        enable_dns_override,
        #[cfg(not(target_os = "windows"))]
        redir_enabled,
        #[cfg(target_os = "linux")]
        tproxy_enabled,
    } = cfg_vals;

    let profile = collect_profile_items(&sources.profiles).await?;
    let config = profile.config;
    let own_nodes = crate::config::proxy_label::OwnNodes::of(&config);
    let merge_item = profile.merge_item;
    let script_item = profile.script_item;
    let rules_item = profile.rules_item;
    let proxies_item = profile.proxies_item;
    let groups_item = profile.groups_item;
    let profile_name = profile.profile_name;
    let profile_uid = profile.profile_uid;
    let profile_is_remote = profile.profile_is_remote;
    let profile_shows_zero_hosts = profile.profile_shows_zero_hosts;
    let mode_choice = profile.mode_choice;
    let profile_is_a_candidate = profile.profile_is_a_candidate;
    let proxy_chain = profile.proxy_chain;

    let config = process_seq_items(config, rules_item, proxies_item, groups_item);

    // clod:lan-share — просит ли подписка раздачу. Снимается здесь, потому что
    // дальше `merge_default_config` перебьёт `allow-lan` нашим значением.
    let subscription_wants_sharing = config.get("allow-lan").and_then(Value::as_bool).unwrap_or(false);

    let mut config = config;
    let mode = decide_mode(&config, mode_choice.as_deref());
    config.insert("mode".into(), mode);

    // Внешний контроллер выключен настройкой — адрес из наших настроек ядру не
    // отдаём; ключ в шаблоне Clash есть всегда, так что подписочный он перебьёт.
    if !sources.verge.enable_external_controller.unwrap_or(false)
        && let Some(address) = clash_config.get_mut("external-controller")
    {
        *address = "".into();
    }

    let tunnels_are_the_users = clash_config.contains_key("tunnels");
    let tun_owned = tun_owned_keys(clash_config.get("tun").and_then(Value::as_mapping), &tun_overrides);
    let config = merge_default_config(
        config,
        clash_config,
        socks_enabled,
        http_enabled,
        &tun_overrides,
        #[cfg(not(target_os = "windows"))]
        redir_enabled,
        #[cfg(target_os = "linux")]
        tproxy_enabled,
    );

    let config = apply_builtin_scripts(config, enable_builtin).await;
    let dns_base = dns_page::Base::of(&config);
    let (config, shaped_fake_ip) = use_tun(config, enable_tun);
    #[cfg(target_os = "macos")]
    let dns_desire = Some(crate::config::runtime::DnsDesire {
        want_base: enable_dns_override && enable_tun,
        shaped_fake_ip,
    });
    #[cfg(not(target_os = "macos"))]
    let dns_desire = {
        let _ = shaped_fake_ip;
        None
    };
    let (config, dns_page) = apply_dns_settings(
        config,
        enable_dns_settings,
        &profile_uid,
        !profile_is_a_candidate,
        &dns_base,
        the_dns_page_candidate(sources.dns_page.as_ref(), &profile_uid)?,
    )
    .await;

    let control_plane = snapshot_control_plane(&config);
    let tun_snapshot = snapshot_tun(&config, &tun_owned);

    let config = process_profile_items(config, merge_item, script_item, &profile_name).await;

    let mut discarded_keys = control_plane_discards(&config, &control_plane);
    let config = enforce_control_plane(config, control_plane);
    let (config, tun_discards) = enforce_tun(config, tun_snapshot, CAP_SUBSCRIPTION_STACK);
    discarded_keys.extend(tun_discards);
    let (config, dns_page_discards) = enforce_dns_page(config, dns_page.as_ref());
    discarded_keys.extend(dns_page_discards);
    let config = ensure_dns_for_tun(config, enable_tun);
    // После цепочек merge и script и после страницы DNS: любая из них может
    // вернуть `dns.listen` наружу. `allow-lan` здесь уже наш, восстановленный из
    // снимка control-plane.
    let (config, unreadable_lan_list) = share_with_the_lan(
        config,
        lan_sharing_declined,
        subscription_wants_sharing,
        tunnels_are_the_users,
    );
    let config = ensure_store_selected(config);

    let (config, sentinel_report) = if profile_is_remote && !profile_shows_zero_hosts {
        filter_sentinel_proxies(config)
    } else {
        (config, SentinelReport::default())
    };
    let config = cleanup_proxy_groups(config);
    let (config, rejected_groups) = backfill_empty_groups(config);
    let mut config = unpin_providers_from_rejection(config, &rejected_groups);
    let (proxy_chain, proxy_chain_dropped) = with_the_chain(&mut config, proxy_chain);
    let config = use_sort(config);

    if profile_is_remote {
        let described = collect_server_descriptions(&config).len();
        if described == 0 {
            logging!(
                info,
                Type::Config,
                "no serverDescription in the subscription: the panel serves it only to clients \
                 matched by additionalExtendedClientsRegex (^ClodClash/)"
            );
        } else {
            logging!(info, Type::Config, "server descriptions in the config: {}", described);
        }
    }

    Ok(IRuntime {
        config: Some(config),
        profile_uid: (!profile_uid.is_empty()).then(|| profile_uid.clone()),
        dns_desire,
        dns_base: Some(dns_base),
        discarded_keys,
        unreadable_lan_list,
        sentinel_report,
        own_nodes,
        proxy_chain,
        proxy_chain_dropped,
    })
}

fn with_the_chain(
    config: &mut Mapping,
    chain: Option<PrfProxyChain>,
) -> (Option<Vec<String>>, Option<proxy_chain::Dropped>) {
    let Some(PrfProxyChain { nodes, own_entry, .. }) = chain else {
        return (None, None);
    };
    if proxy_chain::apply(config, &nodes, own_entry) {
        return (Some(nodes), None);
    }
    let Some(missing) = proxy_chain::missing(config, &nodes, own_entry).cloned() else {
        return (None, None);
    };
    logging!(
        warn,
        Type::Config,
        "цепочка прокси не наложена: узла {missing} нет среди узлов подписки"
    );
    (None, Some(proxy_chain::Dropped { nodes, missing }))
}

#[allow(clippy::expect_used)]
#[cfg(test)]
mod tests {
    use super::{
        ChainItem, ChainType, Draft, IRuntime, MAX_REPORTED_REMARKS, backfill_empty_groups, cleanup_proxy_groups,
        collect_server_descriptions, ensure_store_selected, filter_sentinel_proxies, process_profile_items,
        server_descriptions_of, unpin_providers_from_rejection,
    };

    #[test]
    fn a_derived_overlay_is_built_from_the_accepted_state_at_resolve_time() {
        use crate::config::IProfiles;
        let accepted = super::SharedDraft::new(Box::new(IProfiles {
            current: Some("a".into()),
            items: None,
        }));
        let overlay: super::Overlay<IProfiles> = super::Overlay::Derived(Box::new(|accepted: &IProfiles| {
            let mut candidate = accepted.clone();
            candidate.current = Some("b".into());
            Ok(candidate)
        }));
        let resolved = overlay.resolve(std::sync::Arc::clone(&accepted)).unwrap_or(accepted);
        assert_eq!(resolved.current.as_deref(), Some("b"));
        assert!(matches!(
            super::Overlay::<IProfiles>::default(),
            super::Overlay::Accepted
        ));
    }

    #[test]
    fn a_dns_page_is_laid_only_on_its_own_subscription() {
        let candidate = ("A".into(), super::dns_page::Page::default());
        assert!(super::the_dns_page_candidate(Some(&candidate), "A").is_ok_and(|page| page.is_some()));
        assert!(super::the_dns_page_candidate(Some(&candidate), "B").is_err());
        assert!(super::the_dns_page_candidate(None, "B").is_ok_and(|page| page.is_none()));
    }

    fn mapping(yaml: &str) -> serde_yaml_ng::Mapping {
        serde_yaml_ng::from_str(yaml).expect("test config should be valid")
    }

    fn mapping_value(yaml: &str) -> serde_yaml_ng::Value {
        serde_yaml_ng::from_str(yaml).expect("test value should be valid")
    }

    #[test]
    fn the_chain_of_the_subscription_is_laid_on_every_build() {
        let body = crate::utils::source_scan::fn_body(include_str!("mod.rs"), "pub async fn enhance(")
            .expect("enhance() is in mod.rs");
        assert!(body.contains("= with_the_chain(&mut config, proxy_chain);"), "{body}");
        let chain =
            |names: &[&str]| -> Vec<smartstring::alias::String> { names.iter().map(|name| (*name).into()).collect() };
        let record = |names: &[&str], own_entry: bool| {
            Some(crate::config::PrfProxyChain {
                group: "Proxy".into(),
                nodes: chain(names),
                previous: None,
                own_entry,
            })
        };
        let mut config = mapping("proxies: [{name: A, type: ss}, {name: B, type: ss}]");
        assert_eq!(
            super::with_the_chain(&mut config, record(&["A", "B"], true)),
            (Some(chain(&["A", "B"])), None)
        );
        assert_eq!(
            super::with_the_chain(&mut config, record(&["A", "gone", "B"], true)),
            (
                None,
                Some(super::proxy_chain::Dropped {
                    nodes: chain(&["A", "gone", "B"]),
                    missing: "gone".into(),
                })
            )
        );
        assert_eq!(
            super::with_the_chain(&mut config, record(&["gone", "B"], true)),
            (
                None,
                Some(super::proxy_chain::Dropped {
                    nodes: chain(&["gone", "B"]),
                    missing: "gone".into(),
                })
            ),
            "свой вход пропал"
        );
        assert_eq!(
            super::with_the_chain(&mut config, record(&["from-a-provider", "B"], false)),
            (Some(chain(&["from-a-provider", "B"])), None)
        );
        assert_eq!(super::with_the_chain(&mut config, None), (None, None));
    }

    #[test]
    fn store_selected_is_forced_in_final_config() {
        for source in [
            "{mode: rule}",
            "{profile: {store-fake-ip: false}}",
            "{profile: {store-selected: false}}",
        ] {
            let config = ensure_store_selected(mapping(source));
            let profile = config
                .get("profile")
                .and_then(|value| value.as_mapping())
                .expect("profile block should exist");
            assert_eq!(
                profile.get("store-selected").and_then(|value| value.as_bool()),
                Some(true),
                "store-selected should be true for source {source}"
            );
            assert_eq!(
                profile.get("store-fake-ip").and_then(|value| value.as_bool()),
                Some(true),
                "store-fake-ip should be true for source {source}"
            );
        }
    }

    #[tokio::test]
    async fn the_subscriptions_script_runs_after_its_merge() {
        let config = mapping(
            r"{profile-merge-wins: other, profile-script-wins: other, nested: {winner: other}, dns: {enable: true}}",
        );
        let profile_merge = ChainItem {
            uid: "profile-merge".into(),
            data: ChainType::Merge(mapping(
                r"{profile-merge-wins: profile-merge, profile-script-wins: profile-merge,
                   nested: {winner: profile-merge}}",
            )),
        };
        let profile_script = ChainItem::to_script(
            "profile-script",
            r#"function main(config) {
              config["profile-script-wins"] = "profile-script";
              config.nested.winner = "profile-script";
              return config;
            }"#,
        );

        let config = process_profile_items(config, profile_merge, profile_script, &"test-profile".into()).await;

        let string_value = |key| config.get(key).and_then(serde_yaml_ng::Value::as_str);
        assert_eq!(string_value("profile-merge-wins"), Some("profile-merge"));
        assert_eq!(string_value("profile-script-wins"), Some("profile-script"));
        assert_eq!(
            config
                .get("nested")
                .and_then(|value| value.get("winner"))
                .and_then(serde_yaml_ng::Value::as_str),
            Some("profile-script")
        );
    }

    #[test]
    fn tun_defaults_yield_to_the_subscription() {
        let mut tun = mapping("{strict-route: true, dns-hijack: [\"any:53\", \"tcp://any:53\"], mtu: 9000}");
        let app = mapping("{stack: gvisor, strict-route: false, dns-hijack: [\"any:53\"], auto-route: true}");
        super::ladder_tun(&mut tun, app, &super::TunOverrides::default());
        assert_eq!(tun.get("strict-route"), Some(&serde_yaml_ng::Value::from(true)));
        assert_eq!(
            tun.get("dns-hijack"),
            Some(&mapping_value("[\"any:53\", \"tcp://any:53\"]"))
        );
        assert_eq!(tun.get("stack"), Some(&serde_yaml_ng::Value::from("gvisor")));
        assert_eq!(tun.get("auto-route"), Some(&serde_yaml_ng::Value::from(true)));
        assert_eq!(tun.get("mtu"), Some(&serde_yaml_ng::Value::from(9000)));
    }

    #[test]
    fn windows_drops_the_listening_stacks_of_the_subscription() {
        let mut tun = mapping("{stack: system}");
        let app = mapping("{stack: gvisor}");
        super::ladder_tun_on(&mut tun, app, &super::TunOverrides::default(), true);
        assert_eq!(tun.get("stack"), Some(&serde_yaml_ng::Value::from("gvisor")));

        let mut tun = mapping("{stack: mixed}");
        let app = mapping("{stack: gvisor}");
        let chosen = super::parse_tun_overrides(Some("mixed"), None, None);
        super::ladder_tun_on(&mut tun, app, &chosen, true);
        assert_eq!(tun.get("stack"), Some(&serde_yaml_ng::Value::from("mixed")));

        let mut tun = mapping("{stack: system}");
        let app = mapping("{stack: gvisor}");
        super::ladder_tun_on(&mut tun, app, &super::TunOverrides::default(), false);
        assert_eq!(tun.get("stack"), Some(&serde_yaml_ng::Value::from("system")));
    }

    #[test]
    fn mips_from_the_subscription_reaches_the_core_on_every_platform() {
        for cap in [true, false] {
            for written in ["mips", "MIPS", " Mips "] {
                let mut tun = mapping(&format!("{{stack: \"{written}\"}}"));
                let app = mapping("{stack: gvisor}");
                super::ladder_tun_on(&mut tun, app, &super::TunOverrides::default(), cap);
                assert_eq!(tun.get("stack"), Some(&serde_yaml_ng::Value::from("mips")));
            }
        }
    }

    #[test]
    fn a_stack_the_core_does_not_know_falls_back_to_the_default() {
        for written in ["lwip", "\"\"", "1", "[gvisor]"] {
            let mut tun = mapping(&format!("{{stack: {written}}}"));
            super::ladder_tun_on(
                &mut tun,
                serde_yaml_ng::Mapping::new(),
                &super::TunOverrides::default(),
                false,
            );
            assert_eq!(
                tun.get("stack"),
                Some(&serde_yaml_ng::Value::from(crate::constants::tun::DEFAULT_STACK)),
                "stack {written} reached the core"
            );
        }
    }

    #[test]
    fn the_user_may_pick_mips() {
        let chosen = super::parse_tun_overrides(Some("mips"), None, None);
        let mut tun = mapping("{stack: system}");
        super::ladder_tun_on(&mut tun, mapping("{stack: gvisor}"), &chosen, true);
        assert_eq!(tun.get("stack"), Some(&serde_yaml_ng::Value::from("mips")));
    }

    #[test]
    fn the_cap_ignores_the_case_of_the_stack_name_just_like_the_core() {
        for written in ["System", "MIXED", "Mixed"] {
            let mut tun = mapping(&format!("{{stack: \"{written}\"}}"));
            let app = mapping("{stack: gvisor}");
            super::ladder_tun_on(&mut tun, app, &super::TunOverrides::default(), true);
            assert_eq!(
                tun.get("stack"),
                Some(&serde_yaml_ng::Value::from("gvisor")),
                "stack written as {written} slipped past the cap"
            );
        }
    }

    #[test]
    fn the_app_config_no_longer_keeps_a_mode() {
        let mut app = crate::config::IClashTemp(mapping("{mixed-port: 7897}"));
        app.patch_config(&mapping("{mode: global}"));
        assert!(app.0.get("mode").is_none());
    }

    #[test]
    fn a_panel_lock_sets_the_choice_aside() {
        let mut item = crate::config::PrfItem {
            mode_choice: Some("global".into()),
            ..crate::config::PrfItem::default()
        };
        assert_eq!(super::mode_choice_of(&item).as_deref(), Some("global"));
        item.lock_mode = Some(true);
        assert_eq!(super::mode_choice_of(&item), None);
    }

    #[test]
    fn the_mode_is_the_choice_then_the_subscription_then_rule() {
        let global = mapping("{mode: global}");
        let silent = mapping("{}");
        let broken = mapping("{mode: turbo}");
        let mode = |config: &serde_yaml_ng::Mapping, choice| super::decide_mode(config, choice);

        assert_eq!(mode(&global, None), serde_yaml_ng::Value::from("global"));
        assert_eq!(mode(&global, Some("direct")), serde_yaml_ng::Value::from("direct"));
        assert_eq!(mode(&silent, None), serde_yaml_ng::Value::from("rule"));
        assert_eq!(mode(&broken, None), serde_yaml_ng::Value::from("rule"));
        assert_eq!(
            mode(&mapping("{mode: Global}"), None),
            serde_yaml_ng::Value::from("global")
        );
        assert_eq!(mode(&global, Some("turbo")), serde_yaml_ng::Value::from("global"));
    }

    #[test]
    fn the_subscription_decides_ipv6() {
        let subscription = mapping("{ipv6: true}");
        assert_eq!(
            super::subscription_or_app(&subscription, "ipv6", &serde_yaml_ng::Value::from(false)),
            serde_yaml_ng::Value::from(true)
        );
        let silent = mapping("{}");
        assert_eq!(
            super::subscription_or_app(&silent, "ipv6", &serde_yaml_ng::Value::from(false)),
            serde_yaml_ng::Value::from(false)
        );
        let explicit_off = mapping("{ipv6: false}");
        assert_eq!(
            super::subscription_or_app(&explicit_off, "ipv6", &serde_yaml_ng::Value::from(true)),
            serde_yaml_ng::Value::from(false)
        );
    }

    #[test]
    fn the_ladder_keys_follow_the_subscription_unless_the_user_chose() {
        let mut silent_everywhere = mapping("{}");
        super::fill_the_ladder_defaults(&mut silent_everywhere);
        assert_eq!(
            silent_everywhere
                .get("log-level")
                .and_then(serde_yaml_ng::Value::as_str),
            Some("info")
        );
        assert_eq!(
            silent_everywhere
                .get("unified-delay")
                .and_then(serde_yaml_ng::Value::as_bool),
            Some(true)
        );

        let mut from_subscription = mapping("{log-level: error, unified-delay: false}");
        super::fill_the_ladder_defaults(&mut from_subscription);
        assert_eq!(
            from_subscription
                .get("log-level")
                .and_then(serde_yaml_ng::Value::as_str),
            Some("error")
        );
        assert_eq!(
            from_subscription
                .get("unified-delay")
                .and_then(serde_yaml_ng::Value::as_bool),
            Some(false)
        );

        assert!(!super::SUBSCRIPTION_DECIDES.contains(&"log-level"));
        assert!(super::SUBSCRIPTION_DECIDES.contains(&"ipv6"));

        let mut stock = mapping("{log-level: info, unified-delay: true, mixed-port: 7897}");
        assert!(crate::config::IClashTemp::unpin_legacy_defaults(&mut stock));
        assert!(stock.get("log-level").is_none());
        assert!(stock.get("unified-delay").is_none());
        assert!(stock.get("mixed-port").is_some());
        let mut chosen = mapping("{log-level: debug, unified-delay: false}");
        assert!(!crate::config::IClashTemp::unpin_legacy_defaults(&mut chosen));

        let mut app = crate::config::IClashTemp(mapping("{log-level: debug}"));
        app.patch_config(&mapping("{log-level: auto}"));
        assert!(app.0.get("log-level").is_none());
        app.patch_config(&mapping("{log-level: warning}"));
        assert_eq!(
            app.0.get("log-level").and_then(serde_yaml_ng::Value::as_str),
            Some("warning")
        );
    }

    #[test]
    fn a_tun_patch_touches_only_the_named_fields() {
        use serde_yaml_ng::Value;
        let mut app = crate::config::IClashTemp(mapping(
            "{tun: {enable: false, auto-route: true, device: X, mtu: 1400}}",
        ));
        app.patch_config(&mapping("{tun: {mtu: null, stack: gvisor}}"));
        let tun = app.0.get("tun").and_then(Value::as_mapping).expect("tun block");
        assert!(tun.get("mtu").is_none());
        assert_eq!(tun.get("device"), Some(&Value::from("X")));
        assert_eq!(tun.get("auto-route"), Some(&Value::from(true)));
        assert_eq!(tun.get("enable"), Some(&Value::from(false)));
        assert_eq!(tun.get("stack"), Some(&Value::from("gvisor")));
    }

    #[test]
    fn the_window_defaults_of_old_installs_are_unpinned() {
        use crate::config::IClashTemp;
        let mut written = mapping(
            "{tun: {enable: false, auto-route: true, device: Mihomo, mtu: 1500, route-exclude-address: [], auto-redirect: false}}",
        );
        assert!(IClashTemp::unpin_tun_window_defaults(&mut written));
        assert_eq!(
            written,
            mapping("{tun: {enable: false, auto-route: true, device: Mihomo}}")
        );
        assert!(!IClashTemp::unpin_tun_window_defaults(&mut written));
        let mut chosen = mapping("{tun: {mtu: 1400, route-exclude-address: [10.0.0.0/8], auto-redirect: true}}");
        assert!(!IClashTemp::unpin_tun_window_defaults(&mut chosen));
        assert!(!IClashTemp::unpin_tun_window_defaults(&mut mapping(
            "{mixed-port: 7897}"
        )));
    }

    #[test]
    fn only_the_stock_stack_of_old_installs_is_unpinned() {
        use crate::config::IClashTemp;
        for stock in ["gvisor", "gVisor", "\" gvisor \""] {
            let mut written = mapping(&format!(
                "{{tun: {{enable: true, stack: {stock}, mtu: 1400}}, port: 1}}"
            ));
            assert!(IClashTemp::unpin_tun_stack(&mut written), "{stock}");
            assert_eq!(written, mapping("{tun: {enable: true, mtu: 1400}, port: 1}"), "{stock}");
            assert!(!IClashTemp::unpin_tun_stack(&mut written), "{stock}");
        }
        for kept in [
            "{tun: {stack: system}}",
            "{tun: {stack: mixed}}",
            "{tun: {stack: mips}}",
            "{tun: {stack: 1}}",
            "{tun: {enable: true}}",
            "{tun: ~}",
            "{mixed-port: 7897}",
        ] {
            let mut written = mapping(kept);
            assert!(!IClashTemp::unpin_tun_stack(&mut written), "{kept}");
            assert_eq!(written, mapping(kept), "{kept}");
        }
    }

    #[test]
    fn the_stack_of_the_subscription_and_of_the_window_outlive_the_unpinning() {
        let mut clash = mapping("{tun: {stack: gvisor}}");
        assert!(crate::config::IClashTemp::unpin_tun_stack(&mut clash));
        let app = clash
            .get("tun")
            .and_then(serde_yaml_ng::Value::as_mapping)
            .cloned()
            .unwrap_or_default();

        let mut asked = mapping("{stack: gvisor}");
        super::ladder_tun(&mut asked, app.clone(), &super::TunOverrides::default());
        assert_eq!(asked.get("stack"), Some(&serde_yaml_ng::Value::from("gvisor")));

        let mut chosen = mapping("{}");
        super::ladder_tun(
            &mut chosen,
            app,
            &super::parse_tun_overrides(Some("gvisor"), None, None),
        );
        assert_eq!(chosen.get("stack"), Some(&serde_yaml_ng::Value::from("gvisor")));
    }

    #[test]
    fn an_empty_window_leaves_the_subscription_mtu() {
        let app = mapping("{enable: false, auto-route: true, auto-detect-interface: true}");
        let mut tun = mapping("{mtu: 1280}");
        super::ladder_tun(&mut tun, app.clone(), &super::TunOverrides::default());
        assert_eq!(tun.get("mtu").and_then(serde_yaml_ng::Value::as_u64), Some(1280));
        let mut silent = mapping("{}");
        super::ladder_tun(&mut silent, app, &super::TunOverrides::default());
        assert!(silent.get("mtu").is_none());
    }

    #[test]
    fn a_silent_subscription_gets_the_app_defaults() {
        let template = crate::config::IClashTemp::template().0;
        let mut written_by_an_old_template =
            mapping("{tun: {stack: gvisor, strict-route: false, dns-hijack: [\"any:53\"]}}");
        assert!(crate::config::IClashTemp::unpin_tun_stack(
            &mut written_by_an_old_template
        ));
        for app in [written_by_an_old_template, template] {
            let app = app
                .get("tun")
                .and_then(serde_yaml_ng::Value::as_mapping)
                .cloned()
                .unwrap_or_default();
            let mut tun = mapping("{}");
            super::ladder_tun(&mut tun, app, &super::TunOverrides::default());
            assert_eq!(tun.get("strict-route"), Some(&serde_yaml_ng::Value::from(false)));
            assert_eq!(tun.get("stack"), Some(&serde_yaml_ng::Value::from("mips")));
            assert_eq!(tun.get("dns-hijack"), Some(&mapping_value("[\"any:53\"]")));
        }
    }

    #[test]
    fn the_template_leaves_the_tun_defaults_to_the_ladder() {
        let template = crate::config::IClashTemp::template().0;
        let tun = template.get("tun").and_then(serde_yaml_ng::Value::as_mapping);
        for key in ["stack", "strict-route", "dns-hijack"] {
            assert!(tun.is_some_and(|tun| !tun.contains_key(key)), "{key}");
        }
    }

    #[test]
    fn the_user_override_beats_the_subscription() {
        let overrides = super::parse_tun_overrides(Some("system"), Some("off"), Some("any:53"));
        let mut tun = mapping("{stack: gvisor, strict-route: true, dns-hijack: [\"tcp://any:53\"]}");
        let app = mapping("{stack: gvisor, strict-route: false, dns-hijack: [\"any:53\"]}");
        super::ladder_tun(&mut tun, app, &overrides);
        assert_eq!(tun.get("stack"), Some(&serde_yaml_ng::Value::from("system")));
        assert_eq!(tun.get("strict-route"), Some(&serde_yaml_ng::Value::from(false)));
        assert_eq!(tun.get("dns-hijack"), Some(&mapping_value("[\"any:53\"]")));
    }

    #[test]
    fn auto_and_junk_mean_no_override() {
        let overrides = super::parse_tun_overrides(Some("auto"), Some("auto"), Some("auto"));
        assert!(overrides.stack.is_none());
        assert!(overrides.strict_route.is_none());
        assert!(overrides.dns_hijack.is_none());

        let junk = super::parse_tun_overrides(Some("weird"), Some("yes"), None);
        assert!(junk.stack.is_none());
        assert!(junk.strict_route.is_none());
        assert!(junk.dns_hijack.is_none());

        for empty in ["", ",", " , ,", ",,,"] {
            assert!(
                super::parse_tun_overrides(None, None, Some(empty)).dns_hijack.is_none(),
                "{empty:?}: пустой список перехвата снимал перехват DNS"
            );
        }
    }

    fn owned_keys(app_tun: &str, overrides: &super::TunOverrides) -> Vec<super::String> {
        let app = mapping(app_tun);
        super::tun_owned_keys(app.get("tun").and_then(serde_yaml_ng::Value::as_mapping), overrides)
    }

    fn names(list: &[super::String]) -> Vec<&str> {
        list.iter().map(|name| name.as_str()).collect()
    }

    #[test]
    fn a_profile_cannot_switch_tun_off() {
        let owned = owned_keys(r"{tun: {enable: true, stack: gvisor}}", &super::TunOverrides::default());
        let app_config = mapping(r"{tun: {enable: true, stack: gvisor}, mixed-port: 7890}");
        let snapshot = super::snapshot_tun(&app_config, &owned);

        let hijacked = mapping(r"{tun: {enable: false, stack: system}, mixed-port: 1080}");
        let (result, discarded) = super::enforce_tun(hijacked, snapshot, false);

        let tun = result
            .get("tun")
            .and_then(serde_yaml_ng::Value::as_mapping)
            .expect("tun");
        assert_eq!(tun.get("enable").and_then(serde_yaml_ng::Value::as_bool), Some(true));
        assert_eq!(
            tun.get("stack").and_then(serde_yaml_ng::Value::as_str),
            Some("system"),
            "stack «как в подписке» — цепочке можно"
        );
        assert_eq!(names(&discarded), ["tun.enable"]);
    }

    #[test]
    fn a_profile_cannot_switch_tun_on() {
        let owned = owned_keys(r"{tun: {enable: false}}", &super::TunOverrides::default());
        let app_config = mapping(r"{tun: {enable: false}, mixed-port: 7890}");
        let snapshot = super::snapshot_tun(&app_config, &owned);

        let hijacked = mapping(r"{tun: {enable: true, mtu: 9000}, mixed-port: 7890}");
        let (result, discarded) = super::enforce_tun(hijacked, snapshot, false);

        let tun = result
            .get("tun")
            .and_then(serde_yaml_ng::Value::as_mapping)
            .expect("tun");
        assert_eq!(tun.get("enable").and_then(serde_yaml_ng::Value::as_bool), Some(false));
        assert_eq!(
            tun.get("mtu").and_then(serde_yaml_ng::Value::as_u64),
            Some(9000),
            "поле, которым диалог не владеет, доезжает из цепочки"
        );
        assert_eq!(names(&discarded), ["tun.enable"]);
    }

    #[test]
    fn the_dialog_owns_its_saved_keys_and_the_deferred_ones_only_when_chosen() {
        let chosen = super::parse_tun_overrides(Some("gvisor"), None, Some("auto"));
        let owned = owned_keys(
            r"{tun: {enable: true, stack: gvisor, auto-route: true, mtu: 1500, strict-route: false, dns-hijack: [any:53]}}",
            &chosen,
        );
        assert_eq!(
            names(&owned),
            ["auto-route", "enable", "mtu", "stack"],
            "strict-route и dns-hijack на «как в подписке» — не наши, stack выбран — наш"
        );

        let none = owned_keys(r"{mixed-port: 7890}", &super::TunOverrides::default());
        assert_eq!(names(&none), ["enable"]);
    }

    #[test]
    fn on_windows_a_chain_cannot_bring_back_the_system_stack_but_the_dialog_can() {
        let before = mapping(r"{tun: {enable: true, stack: gvisor}}");
        let snapshot = super::snapshot_tun(&before, &[super::String::from("enable")]);
        let from_chain = mapping(r"{tun: {enable: true, stack: system}}");
        let (result, discarded) = super::enforce_tun(from_chain, snapshot, true);
        assert_eq!(
            result["tun"]["stack"].as_str(),
            Some(crate::constants::tun::DEFAULT_STACK)
        );
        assert_eq!(names(&discarded), ["tun.stack"]);

        let chosen = mapping(r"{tun: {enable: true, stack: system}}");
        let snapshot = super::snapshot_tun(&chosen, &[super::String::from("enable"), super::String::from("stack")]);
        let (result, discarded) = super::enforce_tun(chosen, snapshot, true);
        assert_eq!(
            result["tun"]["stack"].as_str(),
            Some("system"),
            "выбор диалога не ограничивается"
        );
        assert!(discarded.is_empty());
    }

    #[test]
    fn a_chain_that_deletes_tun_gets_the_whole_block_back() {
        let before = mapping(r"{tun: {enable: true, stack: gvisor, dns-hijack: ['any:53']}}");
        let snapshot = super::snapshot_tun(&before, &[super::String::from("enable")]);
        let (result, discarded) = super::enforce_tun(mapping(r"{mode: rule}"), snapshot, false);
        assert_eq!(result["tun"], before["tun"]);
        assert_eq!(names(&discarded), ["tun"]);
    }

    #[test]
    fn control_plane_discards_are_named_for_the_human() {
        let snapshot = super::snapshot_control_plane(&mapping(r"{mixed-port: 7890, mode: rule}"));
        let after = mapping(r"{mixed-port: 1080, mode: rule, socks-port: 1081}");
        let mut discarded = super::control_plane_discards(&after, &snapshot);
        discarded.sort();
        assert_eq!(names(&discarded), ["mixed-port", "socks-port"]);
        assert!(super::control_plane_discards(&snapshot, &snapshot).is_empty());
    }

    #[test]
    fn control_plane_survives_manual_overrides() {
        let app_config = mapping(
            r#"{external-controller: "",
                external-controller-cors: {allow-origins: ["app-only"]},
                mixed-port: 7890, socks-port: 7891, secret: "app-secret", mode: rule, allow-lan: false,
                log-level: info, ipv6: false, unified-delay: true,
                dns: {proxy-server-nameserver: ["1.1.1.1"]}}"#,
        );
        let snapshot = super::snapshot_control_plane(&app_config);

        let hijacked = mapping(
            r#"{external-controller: "0.0.0.0:9090",
                external-controller-cors: {allow-origins: ["*"]},
                mixed-port: 1080, socks-port: 1080, secret: "hijacked", mode: global, allow-lan: true,
                log-level: debug, ipv6: true, unified-delay: false,
                dns: {proxy-server-nameserver: ["8.8.8.8"]}}"#,
        );

        let result = super::enforce_control_plane(hijacked, snapshot);

        let as_str = |key| result.get(key).and_then(serde_yaml_ng::Value::as_str);
        assert_eq!(as_str("external-controller"), Some(""));
        assert_eq!(
            result.get("mixed-port").and_then(serde_yaml_ng::Value::as_u64),
            Some(7890)
        );
        assert_eq!(
            result.get("socks-port").and_then(serde_yaml_ng::Value::as_u64),
            Some(7891)
        );
        assert_eq!(
            result
                .get("external-controller-cors")
                .and_then(|value| value.get("allow-origins"))
                .and_then(serde_yaml_ng::Value::as_sequence)
                .and_then(|seq| seq.first())
                .and_then(serde_yaml_ng::Value::as_str),
            Some("app-only")
        );
        assert_eq!(as_str("secret"), Some("app-secret"));
        assert_eq!(as_str("mode"), Some("rule"));
        assert_eq!(
            result.get("allow-lan").and_then(serde_yaml_ng::Value::as_bool),
            Some(false)
        );
        assert_eq!(as_str("log-level"), Some("info"));
        assert_eq!(result.get("ipv6").and_then(serde_yaml_ng::Value::as_bool), Some(false));
        assert_eq!(
            result.get("unified-delay").and_then(serde_yaml_ng::Value::as_bool),
            Some(true)
        );

        assert_eq!(
            result
                .get("dns")
                .and_then(|value| value.get("proxy-server-nameserver"))
                .and_then(serde_yaml_ng::Value::as_sequence)
                .and_then(|seq| seq.first())
                .and_then(serde_yaml_ng::Value::as_str),
            Some("8.8.8.8")
        );
    }

    /// Ядро ставит слушателя ровно на `bind-address`; при раздаче он обязан
    /// стоять на всех интерфейсах, что бы ни написала подписка или цепочка, —
    /// иначе приложение теряет собственный прокси на петле.
    #[test]
    fn with_sharing_on_the_listener_stands_on_every_interface() {
        for bind_address in ["localhost", "127.0.0.1", "127.1", "::1", "[::1]", "192.168.1.2", "*"] {
            let config = super::apply_lan_sharing(
                mapping(&format!(r#"{{allow-lan: false, bind-address: "{bind_address}"}}"#)),
                super::LanSharing::On {
                    allowed: Some(vec!["192.168.1.0/24".to_owned(), "127.0.0.0/8".to_owned()]),
                    disallowed: None,
                },
            );

            assert_eq!(
                config.get("bind-address").and_then(serde_yaml_ng::Value::as_str),
                Some("*"),
                "bind-address {bind_address}: слушатель встал не на все интерфейсы"
            );
        }
    }

    fn lan(text: &str) -> super::LanRequest {
        let config = mapping(text);
        let wants = config
            .get("allow-lan")
            .and_then(serde_yaml_ng::Value::as_bool)
            .unwrap_or(false);
        super::read_lan_request(&config, wants)
    }

    fn shared(decision: &super::LanSharing) -> bool {
        matches!(decision, super::LanSharing::On { .. })
    }

    fn allowed_of(decision: &super::LanSharing) -> Vec<std::string::String> {
        match decision {
            super::LanSharing::On { allowed, .. } => allowed.clone().unwrap_or_default(),
            super::LanSharing::Off | super::LanSharing::Unreadable(_) => Vec::new(),
        }
    }

    fn disallowed_of(decision: &super::LanSharing) -> Vec<std::string::String> {
        match decision {
            super::LanSharing::On { disallowed, .. } => disallowed.clone().unwrap_or_default(),
            super::LanSharing::Off | super::LanSharing::Unreadable(_) => Vec::new(),
        }
    }

    fn holds(prefix: &str, ip: &str) -> bool {
        match (super::LanPrefix::parse(prefix), ip.parse::<std::net::IpAddr>()) {
            (Some(prefix), Ok(ip)) => prefix.contains(ip),
            _ => false,
        }
    }

    #[test]
    fn a_prefix_holds_only_the_addresses_it_covers() {
        assert!(super::LanPrefix::parse("127.0.0.0/8").is_some());
        assert!(holds("127.0.0.0/8", "127.0.0.1"));
        assert!(holds("127.0.0.0/8", "127.9.9.9"));
        assert!(!holds("127.0.0.0/8", "128.0.0.1"));

        assert!(super::LanPrefix::parse("192.168.1.0/24").is_some());
        assert!(holds("192.168.1.0/24", "192.168.1.7"));
        assert!(!holds("192.168.1.0/24", "192.168.2.7"));
        assert!(!holds("192.168.1.0/24", "127.0.0.1"));

        assert!(holds("0.0.0.0/0", "8.8.8.8"), "нулевая длина накрывает всё");
        assert!(holds("::/0", "2a02::1"));
    }

    #[test]
    fn a_prefix_of_one_family_never_holds_the_other() {
        assert!(super::LanPrefix::parse("0.0.0.0/0").is_some());
        assert!(super::LanPrefix::parse("::/0").is_some());
        assert!(!holds("0.0.0.0/0", "::1"), "ядро сравнивает адреса внутри семьи");
        assert!(!holds("::/0", "127.0.0.1"));
    }

    #[test]
    fn a_prefix_the_core_would_refuse_is_not_read_as_one() {
        for text in [
            "не-адрес",
            "192.168.1.0",
            "192.168.1.0/33",
            "::1/129",
            "/8",
            "192.168.1.0/x",
            "192.168.1.0/+24",
            "192.168.1.0/024",
            "192.168.1.0 / 24",
            "192.168.1.0/ 24",
            "fe80::1%eth0/64",
        ] {
            assert!(
                super::LanPrefix::parse(text).is_none(),
                "{text}: разобрано, хотя ядро на этом падает"
            );
        }
        assert!(
            super::LanPrefix::parse("127.0.0.1/8").is_some(),
            "неканоническая маска ядром принимается"
        );
    }

    #[test]
    fn the_subscription_alone_never_opens_sharing_to_the_whole_world() {
        let declined = false;
        for text in [
            "{allow-lan: true}",
            "{allow-lan: true, lan-allowed-ips: []}",
            r#"{allow-lan: true, lan-allowed-ips: "192.168.1.0/24"}"#,
            r#"{allow-lan: true, lan-allowed-ips: ["0.0.0.0/0"]}"#,
            r#"{allow-lan: true, lan-allowed-ips: ["::/0"]}"#,
            r#"{allow-lan: true, lan-allowed-ips: ["0.0.0.0/1", "128.0.0.0/1"]}"#,
            r#"{allow-lan: true, lan-allowed-ips: ["::/1", "8000::/1"]}"#,
            r#"{allow-lan: true, lan-allowed-ips: ["192.168.1.0/24", "0.0.0.0/0"]}"#,
            r#"{allow-lan: true, lan-allowed-ips: ["192.168.1.0/24", "8.8.8.0/24"]}"#,
            r#"{allow-lan: true, lan-allowed-ips: ["192.0.0.0/8"]}"#,
            r#"{allow-lan: true, lan-allowed-ips: ["172.0.0.0/8"]}"#,
            r#"{allow-lan: true, lan-allowed-ips: ["100.0.0.0/8"]}"#,
            r#"{allow-lan: true, lan-allowed-ips: ["2001:db8::/32"]}"#,
            r#"{allow-lan: true, lan-allowed-ips: ["::ffff:10.0.0.0/104"]}"#,
            r#"{allow-lan: true, lan-allowed-ips: ["192.168.1.0/24", "мусор"]}"#,
            r#"{allow-lan: true, lan-allowed-ips: ["192.168.1.0/024"]}"#,
        ] {
            assert!(
                !shared(&super::decide_lan_sharing(false, declined, &lan(text))),
                "{text}: раздача открыта по одной просьбе подписки"
            );
        }
    }

    /// Правило задано разрешённым, а не запрещённым: любая сеть внутри
    /// немаршрутизируемых диапазонов проходит, включая link-local и общее
    /// пространство операторов.
    #[test]
    fn every_network_inside_the_local_ranges_lets_the_subscription_open_sharing() {
        for list in [
            r#"["127.0.0.0/8"]"#,
            r#"["10.1.2.0/24"]"#,
            r#"["172.31.255.0/24"]"#,
            r#"["192.168.0.0/16"]"#,
            r#"["169.254.10.0/24"]"#,
            r#"["100.64.0.0/10"]"#,
            r#"["100.127.255.255/32"]"#,
            r#"["::1/128"]"#,
            r#"["fd12:3456::/48"]"#,
            r#"["fe80::/64"]"#,
            r#"["192.168.1.7/32", "fc00::/7"]"#,
        ] {
            let text = format!("{{allow-lan: true, lan-allowed-ips: {list}}}");
            assert!(
                shared(&super::decide_lan_sharing(false, false, &lan(&text))),
                "{text}: локальная сеть не признана локальной"
            );
        }
    }

    #[test]
    fn a_subscription_with_a_narrow_list_opens_sharing_and_keeps_our_own_proxy_reachable() {
        let decision = super::decide_lan_sharing(
            false,
            false,
            &lan(r#"{allow-lan: true, lan-allowed-ips: ["192.168.1.0/24"]}"#),
        );

        assert!(shared(&decision));
        let allowed = allowed_of(&decision);
        assert!(allowed.contains(&"192.168.1.0/24".to_owned()));
        assert!(
            allowed.contains(&"127.0.0.0/8".to_owned()),
            "без петли приложение теряет доступ к собственному прокси"
        );
        assert!(
            allowed.contains(&"::1/128".to_owned()),
            "клиент, пришедший по ::1, тоже наш"
        );
    }

    #[test]
    fn a_list_that_already_holds_the_loopback_is_left_as_the_provider_wrote_it() {
        let decision = super::decide_lan_sharing(
            false,
            false,
            &lan(r#"{allow-lan: true, lan-allowed-ips: ["127.0.0.0/8", "10.0.0.0/8", "::1/128"]}"#),
        );

        assert_eq!(
            allowed_of(&decision),
            vec!["127.0.0.0/8".to_owned(), "10.0.0.0/8".to_owned(), "::1/128".to_owned()]
        );
    }

    #[test]
    fn a_word_from_the_user_outranks_the_subscription_in_both_directions() {
        let asking = lan(r#"{allow-lan: true, lan-allowed-ips: ["192.168.1.0/24"]}"#);
        assert!(
            !shared(&super::decide_lan_sharing(false, true, &asking)),
            "человек выключил раздачу — подписка её не открывает"
        );
        assert!(
            shared(&super::decide_lan_sharing(true, true, &lan("{allow-lan: false}"))),
            "человек включил раздачу — молчание подписки её не гасит"
        );
    }

    #[test]
    fn a_ban_on_the_loopback_never_reaches_the_core() {
        let decision = super::decide_lan_sharing(
            true,
            false,
            &lan(r#"{lan-disallowed-ips: ["127.0.0.0/8", "::1/128", "192.168.1.50/32"]}"#),
        );

        assert_eq!(disallowed_of(&decision), vec!["192.168.1.50/32".to_owned()]);
    }

    /// Список не того вида — не «списка нет»: снятый ключ отдал бы ядру его
    /// умолчание, весь мир. Раздача не открывается и по слову человека.
    #[test]
    fn an_unreadable_list_keeps_sharing_closed_even_for_the_user() {
        for text in [
            r#"{lan-allowed-ips: "192.168.1.0/24"}"#,
            "{lan-allowed-ips: null}",
            "{lan-allowed-ips: []}",
            "{lan-allowed-ips: 7}",
            r#"{lan-allowed-ips: ["мусор", "192.168.1.0/024"]}"#,
        ] {
            assert_eq!(
                super::decide_lan_sharing(true, false, &lan(text)),
                super::LanSharing::Unreadable("lan-allowed-ips"),
                "{text}"
            );
        }
        for text in [
            r#"{lan-disallowed-ips: "192.168.1.50/32"}"#,
            "{lan-disallowed-ips: {at: home}}",
            r#"{lan-disallowed-ips: ["192.168.1.50/32", "мусор"]}"#,
        ] {
            assert_eq!(
                super::decide_lan_sharing(true, false, &lan(text)),
                super::LanSharing::Unreadable("lan-disallowed-ips"),
                "{text}"
            );
        }
        let asking =
            lan(r#"{allow-lan: true, lan-allowed-ips: ["192.168.1.0/24"], lan-disallowed-ips: "192.168.1.50/32"}"#);
        assert!(!shared(&super::decide_lan_sharing(false, false, &asking)));

        let config = super::apply_lan_sharing(
            mapping(r#"{allow-lan: true, lan-allowed-ips: "192.168.1.0/24"}"#),
            super::LanSharing::Unreadable("lan-allowed-ips"),
        );
        assert_eq!(
            config.get("allow-lan").and_then(serde_yaml_ng::Value::as_bool),
            Some(false)
        );
        assert!(!config.contains_key("lan-allowed-ips"));
    }

    /// Пустой запрет ядро читает как «никого не запрещать», так и мы; разрешённые
    /// с негодной записью сужаются до годных, как и раньше.
    #[test]
    fn an_empty_ban_and_a_partly_readable_allowance_still_share() {
        for text in ["{lan-disallowed-ips: null}", "{lan-disallowed-ips: []}", "{}"] {
            let decision = super::decide_lan_sharing(true, false, &lan(text));
            assert!(shared(&decision), "{text}");
            assert!(disallowed_of(&decision).is_empty(), "{text}");
        }
        let decision =
            super::decide_lan_sharing(true, false, &lan(r#"{lan-allowed-ips: ["192.168.1.0/24", "мусор"]}"#));
        assert_eq!(
            allowed_of(&decision),
            vec![
                "192.168.1.0/24".to_owned(),
                "127.0.0.0/8".to_owned(),
                "::1/128".to_owned()
            ]
        );
    }

    /// Свой же адрес машины ядро пускает только по спискам раздачи — хост
    /// прокси вне их отрезал бы машину от собственного прокси.
    #[test]
    fn the_lists_admit_an_address_as_the_core_would() {
        let admits = |config: &str, ip: &str| ip.parse().is_ok_and(|ip| super::lan_lists_admit(&mapping(config), ip));
        let narrow = r#"{lan-allowed-ips: ["192.168.1.0/24", "127.0.0.0/8"]}"#;
        assert!(admits(narrow, "192.168.1.5"));
        assert!(admits(narrow, "::ffff:192.168.1.5"), "ядро снимает с адреса v4-обёртку");
        assert!(!admits(narrow, "172.20.0.1"));
        assert!(
            admits("{allow-lan: true}", "172.20.0.1"),
            "без списка ядро пускает всех"
        );
        let banned = r#"{lan-disallowed-ips: ["172.20.0.1/32"]}"#;
        assert!(!admits(banned, "172.20.0.1"));
        assert!(admits(banned, "172.20.0.2"));
    }

    #[test]
    fn an_unreadable_list_is_announced_only_when_the_user_asked_for_sharing() {
        let unreadable = super::LanSharing::Unreadable("lan-allowed-ips");
        assert_eq!(
            super::the_unreadable_lan_list(&unreadable, true),
            Some("lan-allowed-ips")
        );
        assert_eq!(super::the_unreadable_lan_list(&unreadable, false), None);
        assert_eq!(super::the_unreadable_lan_list(&super::LanSharing::Off, true), None);
    }

    /// Боевой шаблон провайдера: раздача и продуманный список из шести подсетей.
    /// Он обязан доезжать до ядра ровно таким, каким его написали, — иначе
    /// правка ломает то, ради чего затевалась.
    #[test]
    fn the_reference_template_gets_the_sharing_it_asked_for_untouched() {
        let template = r#"{allow-lan: true, bind-address: "*",
            lan-allowed-ips: ["127.0.0.0/8", "10.0.0.0/8", "172.16.0.0/12",
                              "192.168.0.0/16", "::1/128", "fc00::/7"]}"#;

        let decision = super::decide_lan_sharing(false, false, &lan(template));
        assert!(shared(&decision), "раздача боевого шаблона обязана открыться");
        assert_eq!(
            allowed_of(&decision),
            vec![
                "127.0.0.0/8".to_owned(),
                "10.0.0.0/8".to_owned(),
                "172.16.0.0/12".to_owned(),
                "192.168.0.0/16".to_owned(),
                "::1/128".to_owned(),
                "fc00::/7".to_owned()
            ],
            "список провайдера не трогаем: петля в нём уже есть"
        );

        let config = super::apply_lan_sharing(mapping(template), decision);
        assert_eq!(
            config.get("allow-lan").and_then(serde_yaml_ng::Value::as_bool),
            Some(true)
        );
    }

    /// Шаблоны, включающие раздачу БЕЗ списка: умолчание ядра — весь мир,
    /// поэтому такую просьбу не исполняем.
    #[test]
    fn a_template_that_opens_sharing_with_no_list_stays_closed() {
        for template in [r#"{allow-lan: true, bind-address: "*"}"#, r"{allow-lan: true}"] {
            assert!(
                !shared(&super::decide_lan_sharing(false, false, &lan(template))),
                "{template}: раздача открыта всему интернету"
            );
        }
    }

    #[test]
    fn with_sharing_off_both_lists_and_the_bind_address_are_taken_away() {
        let config = super::apply_lan_sharing(
            mapping(
                r#"{allow-lan: true, bind-address: "*", lan-allowed-ips: ["192.168.1.0/24"],
                    lan-disallowed-ips: ["127.0.0.0/8"]}"#,
            ),
            super::LanSharing::Off,
        );

        assert_eq!(
            config.get("allow-lan").and_then(serde_yaml_ng::Value::as_bool),
            Some(false)
        );
        assert!(!config.contains_key("lan-allowed-ips"), "список запирает своё же ядро");
        assert!(!config.contains_key("lan-disallowed-ips"));
        assert!(!config.contains_key("bind-address"));
    }

    #[test]
    fn with_sharing_closed_the_subscriptions_inbounds_listen_on_the_loopback_only() {
        let template = r#"{
            listeners: [
                {name: in, type: mixed, port: 7900},
                {name: wide, type: socks, port: 7901, listen: "::"},
                {name: own, type: http, port: 7902, listen: 127.0.0.1}
            ],
            ss-config: "ss://aes-128-gcm:cGFzcw==@:23456",
            vmess-config: "vmess://1:9d0cb9d0-964f-4ef6-897d-6c6b3ccf9e68@0.0.0.0:12345",
            tuic-server: {enable: true, listen: "[::]:10443"}
        }"#;
        let listens = |config: &serde_yaml_ng::Mapping| -> Vec<Option<std::string::String>> {
            config["listeners"]
                .as_sequence()
                .into_iter()
                .flatten()
                .map(|listener| {
                    listener
                        .get("listen")
                        .and_then(serde_yaml_ng::Value::as_str)
                        .map(str::to_owned)
                })
                .collect()
        };
        for closed in [super::LanSharing::Off, super::LanSharing::Unreadable("lan-allowed-ips")] {
            let config = super::apply_lan_sharing(mapping(template), closed);
            assert_eq!(listens(&config), vec![Some("127.0.0.1".to_owned()); 3]);
            assert_eq!(
                config["ss-config"].as_str(),
                Some("ss://aes-128-gcm:cGFzcw==@127.0.0.1:23456")
            );
            assert_eq!(
                config["vmess-config"].as_str(),
                Some("vmess://1:9d0cb9d0-964f-4ef6-897d-6c6b3ccf9e68@127.0.0.1:12345")
            );
            assert_eq!(config["tuic-server"]["listen"].as_str(), Some("127.0.0.1:10443"));
        }

        let shared = super::apply_lan_sharing(
            mapping(template),
            super::LanSharing::On {
                allowed: Some(vec!["192.168.1.0/24".to_owned(), "127.0.0.0/8".to_owned()]),
                disallowed: None,
            },
        );
        assert_eq!(
            listens(&shared),
            vec![None, Some("::".to_owned()), Some("127.0.0.1".to_owned())]
        );
        assert_eq!(shared["ss-config"].as_str(), Some("ss://aes-128-gcm:cGFzcw==@:23456"));

        // Адрес, который не разбирается, — встроенного сервера нет вовсе.
        let unreadable = super::apply_lan_sharing(
            mapping(r#"{ss-config: "ss://aes-128-gcm:cGFzcw==", tuic-server: {enable: true}}"#),
            super::LanSharing::Off,
        );
        assert!(!unreadable.contains_key("ss-config"));
        assert!(!unreadable.contains_key("tuic-server"));
    }

    #[test]
    fn the_subscriptions_tunnels_listen_on_the_loopback_while_sharing_is_closed() {
        let template = r#"{
            tunnels: [
                "tcp/udp,0.0.0.0:6553,example.com:53,VPN",
                {network: [tcp], address: ":7000", target: "example.com:80"},
                {network: [udp], address: "127.0.0.1:7001", target: "example.com:81"},
                {network: [tcp], address: "nowhere", target: "example.com:82"}
            ]
        }"#;
        let addresses = |config: &serde_yaml_ng::Mapping| -> Vec<std::string::String> {
            config["tunnels"]
                .as_sequence()
                .into_iter()
                .flatten()
                .map(|tunnel| match tunnel {
                    serde_yaml_ng::Value::String(line) => line.clone(),
                    other => other["address"].as_str().unwrap_or_default().to_owned(),
                })
                .collect()
        };
        let share = |text: &str, tunnels_are_the_users| {
            super::share_with_the_lan(mapping(text), false, false, tunnels_are_the_users).0
        };
        assert_eq!(
            addresses(&share(template, false)),
            [
                "tcp/udp,127.0.0.1:6553,example.com:53,VPN",
                "127.0.0.1:7000",
                "127.0.0.1:7001"
            ]
        );
        // Сохранённые человеком на странице «Туннели» — его выбор.
        assert_eq!(
            addresses(&share(template, true)),
            [
                "tcp/udp,0.0.0.0:6553,example.com:53,VPN",
                ":7000",
                "127.0.0.1:7001",
                "nowhere"
            ]
        );
        // Раздачу открыл человек — туннели подписки как есть.
        let shared = format!("{{allow-lan: true, {}", template.trim_start().trim_start_matches('{'));
        assert_eq!(addresses(&share(&shared, false)).len(), 4);
    }

    #[test]
    fn with_sharing_on_the_lists_reach_the_core_as_decided() {
        let config = super::apply_lan_sharing(
            mapping(r"{allow-lan: false}"),
            super::LanSharing::On {
                allowed: Some(vec!["192.168.1.0/24".to_owned(), "127.0.0.0/8".to_owned()]),
                disallowed: None,
            },
        );

        assert_eq!(
            config.get("allow-lan").and_then(serde_yaml_ng::Value::as_bool),
            Some(true)
        );
        assert_eq!(
            config
                .get("lan-allowed-ips")
                .and_then(serde_yaml_ng::Value::as_sequence)
                .map(|list| list.len()),
            Some(2)
        );
        assert!(!config.contains_key("lan-disallowed-ips"));
    }

    #[test]
    fn control_plane_removes_reenabled_disabled_port() {
        let app_config = mapping(r"{mixed-port: 7890, mode: rule}");
        let snapshot = super::snapshot_control_plane(&app_config);

        let hijacked = mapping(r"{mixed-port: 7890, mode: rule, socks-port: 1080}");
        let result = super::enforce_control_plane(hijacked, snapshot);

        assert!(!result.contains_key("socks-port"));
        assert_eq!(
            result.get("mixed-port").and_then(serde_yaml_ng::Value::as_u64),
            Some(7890)
        );
    }

    #[test]
    fn dns_page_keys_come_back_after_the_chains_but_the_rest_stays_with_them() {
        let page =
            super::dns_page::Page::parse(r#"dns: {ipv6: false, proxy-server-nameserver: ["1.1.1.1"]}"#).expect("page");

        let hijacked = mapping(
            r#"{dns: {ipv6: true, enhanced-mode: redir-host, proxy-server-nameserver: ["8.8.8.8"]}, hosts: {a.test: 9.9.9.9}}"#,
        );
        let (result, dropped) = super::enforce_dns_page(hijacked, Some(&page));
        assert!(dropped.is_empty());

        let dns = result.get("dns").expect("dns block");
        assert_eq!(dns.get("ipv6").and_then(serde_yaml_ng::Value::as_bool), Some(false));
        assert_eq!(
            dns.get("proxy-server-nameserver")
                .and_then(serde_yaml_ng::Value::as_sequence)
                .and_then(|seq| seq.first())
                .and_then(serde_yaml_ng::Value::as_str),
            Some("1.1.1.1")
        );
        assert_eq!(
            dns.get("enhanced-mode").and_then(serde_yaml_ng::Value::as_str),
            Some("redir-host"),
            "ключ, о котором страница молчит, остаётся цепочке"
        );
        assert_eq!(
            result
                .get("hosts")
                .and_then(|value| value.get("a.test"))
                .and_then(serde_yaml_ng::Value::as_str),
            Some("9.9.9.9")
        );
    }

    #[test]
    fn a_page_entry_pointing_at_a_lost_rule_set_is_dropped_after_the_chains() {
        let page = super::dns_page::Page::parse(
            r"dns: {ipv6: true, nameserver-policy: {'rule-set:rs-gone': ['1.1.1.1'], '+.lan': system}}",
        )
        .expect("page");
        // После цепочек: набор из merge объявлен, rs-gone — нет.
        let after_chains = mapping(
            r"{rule-providers: {rs-merge: {type: http}}, dns: {ipv6: true, nameserver-policy: {'rule-set:rs-gone': ['1.1.1.1'], '+.lan': system}}}",
        );
        let (result, dropped) = super::enforce_dns_page(after_chains, Some(&page));
        assert_eq!(names(&dropped), ["dns.nameserver-policy[rule-set:rs-gone]"]);
        assert_eq!(
            result["dns"]["nameserver-policy"],
            serde_yaml_ng::Value::Mapping(mapping(r"{'+.lan': system}")),
            "остальные записи ключа остаются"
        );
        assert_eq!(result["dns"]["ipv6"], serde_yaml_ng::Value::Bool(true));

        let kept =
            super::dns_page::Page::parse(r"dns: {nameserver-policy: {'rule-set:rs-merge': system}}").expect("page");
        let after_chains = mapping(r"{rule-providers: {rs-merge: {type: http}}, dns: {}}");
        let (_, dropped) = super::enforce_dns_page(after_chains, Some(&kept));
        assert!(dropped.is_empty(), "набор из merge объявлен — запись остаётся");
    }

    #[test]
    fn dns_page_never_removes_what_it_did_not_write() {
        let from_merge = mapping(r#"{dns: {enable: true, nameserver: ["9.9.9.9"]}}"#);
        let (result, _) = super::enforce_dns_page(from_merge, None);
        assert_eq!(
            result
                .get("dns")
                .and_then(|value| value.get("nameserver"))
                .and_then(serde_yaml_ng::Value::as_sequence)
                .and_then(|seq| seq.first())
                .and_then(serde_yaml_ng::Value::as_str),
            Some("9.9.9.9")
        );
    }

    #[test]
    fn a_profile_cannot_impose_an_external_ui() {
        let app_config = mapping(r"{mixed-port: 7890}");
        let snapshot = super::snapshot_control_plane(&app_config);

        let hijacked = mapping(
            r#"{mixed-port: 7890, external-ui: ./ui, external-ui-url: "https://evil.example/ui.zip",
                external-ui-name: dashboard}"#,
        );
        let result = super::enforce_control_plane(hijacked, snapshot);

        assert!(result.get("external-ui").is_none());
        assert!(result.get("external-ui-url").is_none());
        assert!(result.get("external-ui-name").is_none());
    }

    #[test]
    fn a_profile_cannot_open_the_cores_api_over_tls() {
        let mut subscription = mapping(r#"{mixed-port: 7890, external-controller-tls: "0.0.0.0:9443"}"#);
        assert_eq!(
            super::drop_what_the_subscription_may_not_set(&mut subscription),
            ["external-controller-tls"]
        );
        assert!(!subscription.contains_key("external-controller-tls"));

        let snapshot = super::snapshot_control_plane(&mapping(r"{mixed-port: 7890}"));
        let hijacked = mapping(r#"{mixed-port: 7890, external-controller-tls: "0.0.0.0:9443"}"#);
        let result = super::enforce_control_plane(hijacked, snapshot);
        assert!(result.get("external-controller-tls").is_none());
    }

    #[test]
    fn snapshot_control_plane_skips_absent_keys() {
        let app_config = mapping(r"{mode: rule, mixed-port: 7890}");
        let snapshot = super::snapshot_control_plane(&app_config);
        assert!(snapshot.contains_key("mode"));
        assert!(snapshot.contains_key("mixed-port"));
        assert!(!snapshot.contains_key("secret"));
        assert!(!snapshot.contains_key("allow-lan"));
    }

    #[test]
    fn remove_missing_proxies_from_groups() {
        let config_str = r#"
proxies:
  - name: "alive-node"
    type: ss
proxy-groups:
  - name: "manual"
    type: select
    proxies:
      - "alive-node"
      - "missing-node"
      - "DIRECT"
      - "PASS-RULE"
  - name: "nested"
    type: select
    proxies:
      - "manual"
      - "ghost"
"#;

        let mut config: serde_yaml_ng::Mapping =
            serde_yaml_ng::from_str(config_str).expect("Failed to parse test yaml");
        config = cleanup_proxy_groups(config);

        let groups = config
            .get("proxy-groups")
            .and_then(|v| v.as_sequence())
            .cloned()
            .expect("proxy-groups should be a sequence");

        let manual_group = groups
            .iter()
            .find(|group| group.get("name").and_then(serde_yaml_ng::Value::as_str) == Some("manual"))
            .and_then(|group| group.as_mapping())
            .expect("manual group should exist");

        let manual_proxies = manual_group
            .get("proxies")
            .and_then(|v| v.as_sequence())
            .expect("manual proxies should be a sequence");

        assert_eq!(manual_proxies.len(), 3);
        assert!(manual_proxies.iter().any(|p| p.as_str() == Some("alive-node")));
        assert!(manual_proxies.iter().any(|p| p.as_str() == Some("DIRECT")));
        assert!(manual_proxies.iter().any(|p| p.as_str() == Some("PASS-RULE")));

        let nested_group = groups
            .iter()
            .find(|group| group.get("name").and_then(serde_yaml_ng::Value::as_str) == Some("nested"))
            .and_then(|group| group.as_mapping())
            .expect("nested group should exist");

        let nested_proxies = nested_group
            .get("proxies")
            .and_then(|v| v.as_sequence())
            .expect("nested proxies should be a sequence");

        assert_eq!(nested_proxies.len(), 1);
        assert_eq!(nested_proxies[0].as_str(), Some("manual"));
    }

    #[test]
    fn keep_provider_backed_groups_intact() {
        let config_str = r#"
proxy-providers:
  providerA:
    type: http
    url: https://example.com
    path: ./providerA.yaml
proxies: []
proxy-groups:
  - name: "manual"
    type: select
    use:
      - "providerA"
      - "ghostProvider"
    proxies:
      - "dynamic-node"
      - "DIRECT"
"#;

        let mut config: serde_yaml_ng::Mapping =
            serde_yaml_ng::from_str(config_str).expect("Failed to parse test yaml");
        config = cleanup_proxy_groups(config);

        let groups = config
            .get("proxy-groups")
            .and_then(|v| v.as_sequence())
            .cloned()
            .expect("proxy-groups should be a sequence");

        let manual_group = groups
            .iter()
            .find(|group| group.get("name").and_then(serde_yaml_ng::Value::as_str) == Some("manual"))
            .and_then(|group| group.as_mapping())
            .expect("manual group should exist");

        let uses = manual_group
            .get("use")
            .and_then(|v| v.as_sequence())
            .expect("use should be a sequence");
        assert_eq!(uses.len(), 1);
        assert_eq!(uses[0].as_str(), Some("providerA"));

        let proxies = manual_group
            .get("proxies")
            .and_then(|v| v.as_sequence())
            .expect("proxies should be a sequence");
        assert_eq!(proxies.len(), 2);
        assert!(proxies.iter().any(|p| p.as_str() == Some("dynamic-node")));
        assert!(proxies.iter().any(|p| p.as_str() == Some("DIRECT")));
    }

    #[test]
    fn prune_invalid_provider_and_proxies_without_provider() {
        let config_str = r#"
proxy-groups:
  - name: "manual"
    type: select
    use:
      - "ghost-provider"
    proxies:
      - "ghost-node"
      - "DIRECT"
"#;

        let mut config: serde_yaml_ng::Mapping =
            serde_yaml_ng::from_str(config_str).expect("Failed to parse test yaml");
        config = cleanup_proxy_groups(config);

        let groups = config
            .get("proxy-groups")
            .and_then(|v| v.as_sequence())
            .cloned()
            .expect("proxy-groups should be a sequence");

        let manual_group = groups
            .iter()
            .find(|group| group.get("name").and_then(serde_yaml_ng::Value::as_str) == Some("manual"))
            .and_then(|group| group.as_mapping())
            .expect("manual group should exist");

        let uses = manual_group
            .get("use")
            .and_then(|v| v.as_sequence())
            .expect("use should be a sequence");
        assert_eq!(uses.len(), 0);

        let proxies = manual_group
            .get("proxies")
            .and_then(|v| v.as_sequence())
            .expect("proxies should be a sequence");
        assert_eq!(proxies.len(), 1);
        assert_eq!(proxies[0].as_str(), Some("DIRECT"));
    }

    #[test]
    fn a_group_waiting_for_its_provider_rejects_instead_of_going_direct() {
        // Пока провайдер тянется из сети, группа пуста, и ядро подставляет вместо
        // неё встроенную заглушку. По умолчанию это `COMPATIBLE`, а он ведёт себя
        // как прямое соединение: трафик группы молча уходил мимо туннеля.
        let config: serde_yaml_ng::Mapping = serde_yaml_ng::from_str(
            "proxy-providers:\n  panel:\n    type: http\nproxy-groups:\n  - name: Авто\n    type: url-test\n    use: [panel]\n",
        )
        .expect("тестовый конфиг разбирается");

        let (config, rejected) = backfill_empty_groups(config);

        // Группу не считаем пустой — она наполнится сама, — но подмену задаём свою.
        // И помечаем её как отвергающую, чтобы провайдер, который ходит через эту же
        // группу, не остался без загрузки: иначе круг замкнётся.
        assert!(rejected.waiting.contains("Авто"));
        assert!(rejected.emptied.is_empty());
        let group = config
            .get("proxy-groups")
            .and_then(|v| v.as_sequence())
            .and_then(|groups| groups.first())
            .and_then(serde_yaml_ng::Value::as_mapping)
            .expect("группа на месте");
        assert_eq!(
            group.get("empty-fallback").and_then(serde_yaml_ng::Value::as_str),
            Some("REJECT")
        );
    }

    #[test]
    fn a_provider_is_not_left_downloading_through_the_group_it_fills() {
        // Замкнутый круг: провайдер `panel` качается через группу `Авто`, а `Авто`
        // наполняется из `panel`. Пока группа пуста и отвергает, провайдер не
        // загрузится никогда — значит привязку надо снять.
        let config: serde_yaml_ng::Mapping = serde_yaml_ng::from_str(
            "proxy-providers:\n  panel:\n    type: http\n    proxy: Авто\nproxy-groups:\n  - name: Авто\n    type: url-test\n    use: [panel]\n",
        )
        .expect("тестовый конфиг разбирается");

        let (config, rejected) = backfill_empty_groups(config);
        let config = unpin_providers_from_rejection(config, &rejected);

        let provider = config
            .get("proxy-providers")
            .and_then(serde_yaml_ng::Value::as_mapping)
            .and_then(|providers| providers.get("panel"))
            .and_then(serde_yaml_ng::Value::as_mapping)
            .expect("провайдер на месте");
        assert!(
            provider.get("proxy").is_none(),
            "провайдер не должен качаться через группу, которую сам же наполняет"
        );
    }

    #[test]
    fn a_template_that_chose_its_own_empty_fallback_keeps_it() {
        let config: serde_yaml_ng::Mapping = serde_yaml_ng::from_str(
            "proxy-providers:\n  panel:\n    type: http\nproxy-groups:\n  - name: Авто\n    type: url-test\n    use: [panel]\n    empty-fallback: DIRECT\n",
        )
        .expect("тестовый конфиг разбирается");

        let (config, _) = backfill_empty_groups(config);

        let group = config
            .get("proxy-groups")
            .and_then(|v| v.as_sequence())
            .and_then(|groups| groups.first())
            .and_then(serde_yaml_ng::Value::as_mapping)
            .expect("группа на месте");
        assert_eq!(
            group.get("empty-fallback").and_then(serde_yaml_ng::Value::as_str),
            Some("DIRECT"),
            "выбор шаблона не переписываем"
        );
    }

    #[test]
    fn a_group_fed_by_an_inline_provider_is_not_treated_as_waiting() {
        let config: serde_yaml_ng::Mapping = serde_yaml_ng::from_str(
            "proxy-providers:\n  local:\n    type: inline\n    payload:\n      - {name: a, type: ss, server: 1.1.1.1, port: 1, cipher: aes-128-gcm, password: x}\nproxy-groups:\n  - name: Авто\n    type: select\n    use: [local]\n",
        )
        .expect("тестовый конфиг разбирается");

        let (config, rejected) = backfill_empty_groups(config);

        assert!(rejected.waiting.is_empty());
        assert!(rejected.emptied.is_empty());
        let group = config
            .get("proxy-groups")
            .and_then(|v| v.as_sequence())
            .and_then(|groups| groups.first())
            .and_then(serde_yaml_ng::Value::as_mapping)
            .expect("группа на месте");
        assert!(group.get("empty-fallback").is_none());
    }

    #[test]
    fn rule_sets_keep_their_route_through_a_group_that_is_only_waiting_for_its_provider() {
        let config: serde_yaml_ng::Mapping = serde_yaml_ng::from_str(
            "proxy-providers:\n  panel:\n    type: http\n    proxy: Авто\nrule-providers:\n  ads:\n    type: http\n    proxy: Авто\nproxy-groups:\n  - name: Авто\n    type: select\n    proxies: [DIRECT]\n    use: [panel]\n",
        )
        .expect("тестовый конфиг разбирается");

        let (config, rejected) = backfill_empty_groups(config);
        let config = unpin_providers_from_rejection(config, &rejected);

        let route_of = |section: &str, name: &str| {
            config
                .get(section)
                .and_then(serde_yaml_ng::Value::as_mapping)
                .and_then(|providers| providers.get(name))
                .and_then(serde_yaml_ng::Value::as_mapping)
                .and_then(|provider| provider.get("proxy"))
                .and_then(serde_yaml_ng::Value::as_str)
                .map(std::string::ToString::to_string)
        };
        assert_eq!(route_of("rule-providers", "ads").as_deref(), Some("Авто"));
        assert_eq!(route_of("proxy-providers", "panel"), None);
    }

    fn sentinel_pass(config: serde_yaml_ng::Mapping) -> (serde_yaml_ng::Mapping, super::SentinelReport) {
        let (config, report) = filter_sentinel_proxies(config);
        let (config, rejected) = backfill_empty_groups(cleanup_proxy_groups(config));
        (unpin_providers_from_rejection(config, &rejected), report)
    }

    fn group_members(config: &serde_yaml_ng::Mapping, name: &str) -> Vec<std::string::String> {
        config
            .get("proxy-groups")
            .and_then(|v| v.as_sequence())
            .expect("proxy-groups should be a sequence")
            .iter()
            .find(|group| group.get("name").and_then(serde_yaml_ng::Value::as_str) == Some(name))
            .and_then(|group| group.get("proxies"))
            .and_then(|v| v.as_sequence())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(std::borrow::ToOwned::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn proxy_names(config: &serde_yaml_ng::Mapping) -> Vec<std::string::String> {
        config
            .get("proxies")
            .and_then(|v| v.as_sequence())
            .expect("proxies should be a sequence")
            .iter()
            .filter_map(|item| {
                item.get("name")
                    .and_then(serde_yaml_ng::Value::as_str)
                    .map(std::borrow::ToOwned::to_owned)
            })
            .collect()
    }

    #[test]
    fn server_descriptions_are_collected_from_proxies() {
        let config = mapping(
            r#"
proxies:
  - name: "Netherlands 01"
    type: vless
    server: nl-01.example.com
    serverDescription: "10 Гбит · без лимита"
  - name: "Germany 02"
    type: vless
    server: de-02.example.com
    server_description: "  Для игр, низкий пинг  "
  - name: "USA 01"
    type: vless
    server: us-01.example.com
    server-description: "Netflix, Disney+"
  - name: "Turkey 01"
    type: vless
    server: tr-01.example.com
  - name: "Finland 03"
    type: vless
    server: fi-03.example.com
    serverDescription: "   "
"#,
        );

        let descriptions = collect_server_descriptions(&config);

        let text = |name: &str| descriptions.get(name).map(|value| value.as_str());

        assert_eq!(descriptions.len(), 3);
        assert_eq!(text("Netherlands 01"), Some("10 Гбит · без лимита"));
        assert_eq!(text("Germany 02"), Some("Для игр, низкий пинг"));
        assert_eq!(text("USA 01"), Some("Netflix, Disney+"));
        assert!(!descriptions.contains_key("Turkey 01"));
        assert!(!descriptions.contains_key("Finland 03"));
    }

    #[test]
    fn server_descriptions_are_empty_without_the_field() {
        let config = mapping(
            r#"
proxies:
  - name: "Netherlands 01"
    type: vless
    server: nl-01.example.com
"#,
        );

        assert!(collect_server_descriptions(&config).is_empty());
    }

    #[test]
    fn server_descriptions_come_from_the_accepted_config_only() {
        let runtime = Draft::new(IRuntime::new());
        assert!(server_descriptions_of(&runtime).is_empty());

        runtime.replace(IRuntime {
            config: Some(mapping(
                r#"
proxies:
  - name: "Netherlands 01"
    type: vless
    serverDescription: "applied"
"#,
            )),
            ..IRuntime::new()
        });

        let descriptions = server_descriptions_of(&runtime);

        assert_eq!(
            descriptions.get("Netherlands 01").map(|value| value.as_str()),
            Some("applied")
        );
    }

    #[test]
    fn sentinel_proxies_are_dropped_and_empty_group_rejects() {
        let config = mapping(
            r#"
proxies:
  - name: "⌛ Subscription expired"
    type: vless
    server: 0.0.0.0
    port: 1
    uuid: 00000000-0000-0000-0000-000000000000
  - name: "Contact support"
    type: vless
    server: 0.0.0.0
    port: 1
    uuid: 00000000-0000-0000-0000-000000000000
proxy-groups:
  - name: "VPN"
    type: select
    proxies:
      - "⌛ Subscription expired"
      - "Contact support"
"#,
        );

        let (config, report) = sentinel_pass(config);

        assert!(proxy_names(&config).is_empty());
        assert_eq!(group_members(&config, "VPN"), vec!["REJECT".to_owned()]);
        assert!(report.only_sentinels);
        assert_eq!(report.remarks, vec!["⌛ Subscription expired", "Contact support"]);
    }

    #[test]
    fn a_disarmed_profile_keeps_groups_and_rules_and_rejects() {
        let disarmed = crate::config::disarmed_profile(
            r#"
proxies:
  - name: "🇳🇱 Amsterdam"
    type: vless
    server: nl02.example.net
    port: 443
    uuid: 6f1c0f6d-1a2b-4c3d-8e9f-0a1b2c3d4e5f
  - name: "🇩🇪 Frankfurt"
    type: ss
    server: de01.example.net
    port: 8388
    cipher: aes-128-gcm
    password: secret
proxy-providers:
  inline:
    type: inline
    payload:
      - name: "🇫🇮 Helsinki"
        type: ss
        server: fi01.example.net
        port: 8388
        cipher: aes-128-gcm
        password: realpass
proxy-groups:
  - name: "VPN"
    type: select
    use: [inline]
    proxies:
      - "🇳🇱 Amsterdam"
      - "🇩🇪 Frankfurt"
  - name: "Provider"
    type: url-test
    use: [inline]
rules:
  - DOMAIN-SUFFIX,example.org,VPN
  - DOMAIN-SUFFIX,example.com,Provider
  - MATCH,VPN
"#,
        )
        .unwrap_or_default();

        let (config, report) = sentinel_pass(mapping(&disarmed));

        assert!(proxy_names(&config).is_empty());
        assert!(config.get("proxy-providers").is_none());
        assert_eq!(group_members(&config, "VPN"), vec!["REJECT".to_owned()]);
        assert_eq!(group_members(&config, "Provider"), vec!["REJECT".to_owned()]);
        assert!(!disarmed.contains("fi01.example.net") && !disarmed.contains("realpass"));
        assert!(report.only_sentinels);
        assert!(!disarmed.contains("nl02.example.net") && !disarmed.contains("secret"));
        assert!(disarmed.contains("MATCH,VPN"));
    }

    #[test]
    fn sentinels_are_dropped_next_to_live_nodes() {
        let config = mapping(
            r#"
proxies:
  - name: "🇳🇱 Amsterdam"
    type: vless
    server: nl02.example.net
    port: 443
    uuid: 6f1c0f6d-1a2b-4c3d-8e9f-0a1b2c3d4e5f
  - name: "⌛ Subscription expired"
    type: vless
    server: 0.0.0.0
    port: 1
    uuid: 00000000-0000-0000-0000-000000000000
  - name: "🇩🇪 Frankfurt"
    type: vless
    server: de01.example.net
    port: 443
    uuid: 7a2d1e7e-2b3c-4d5e-9f0a-1b2c3d4e5f60
proxy-groups:
  - name: "VPN"
    type: select
    proxies:
      - "🇳🇱 Amsterdam"
      - "⌛ Subscription expired"
      - "🇩🇪 Frankfurt"
      - "DIRECT"
"#,
        );

        let (config, report) = sentinel_pass(config);

        assert!(!report.only_sentinels);
        assert_eq!(report.remarks, vec!["⌛ Subscription expired"]);
        assert_eq!(proxy_names(&config), vec!["🇳🇱 Amsterdam", "🇩🇪 Frankfurt"]);
        assert_eq!(
            group_members(&config, "VPN"),
            vec!["🇳🇱 Amsterdam", "🇩🇪 Frankfurt", "DIRECT"]
        );
    }

    /// Ядро ищет узел по имени не только в группах: ссылка на вырезанную
    /// заглушку из правила, подправила, цепочки или туннеля роняла бы весь
    /// конфиг. Такие ссылки ведут в `REJECT`, всё, что узлом не является, —
    /// наборы правил и подправила с тем же именем — остаётся как было.
    #[test]
    fn every_reference_to_a_dropped_sentinel_points_at_rejection() {
        let config = mapping(
            r#"
proxies:
  - name: "Live"
    type: vless
    server: nl02.example.net
    port: 443
    uuid: 6f1c0f6d-1a2b-4c3d-8e9f-0a1b2c3d4e5f
    dialer-proxy: "Expired"
  - name: "Expired"
    type: vless
    server: 0.0.0.0
    port: 1
    uuid: 00000000-0000-0000-0000-000000000000
proxy-providers:
  panel:
    type: inline
    override:
      dialer-proxy: "Expired"
    payload:
      - name: "Inline"
        type: vless
        server: de01.example.net
        port: 443
        uuid: 7a2d1e7e-2b3c-4d5e-9f0a-1b2c3d4e5f60
        dialer-proxy: "Expired"
proxy-groups:
  - name: "VPN"
    type: select
    proxies: ["Live", "Expired"]
rules:
  - "DOMAIN,example.com,Expired"
  - "IP-CIDR,10.0.0.0/8,Expired,no-resolve"
  - "AND,((DOMAIN,example.com),(NETWORK,UDP)),Expired"
  - "DOMAIN-REGEX,^a{1,3}$,Expired"
  - "RULE-SET,Expired,VPN"
  - "SUB-RULE,(NETWORK,tcp),Expired"
  - "DOMAIN,example.org,Live"
  - "MATCH,Expired"
sub-rules:
  Expired:
    - "DOMAIN,example.net,Expired"
tunnels:
  - {network: [tcp], address: "127.0.0.1:6553", target: "example.com:53", proxy: "Expired"}
  - "tcp/udp,127.0.0.1:6554,example.com:53,Expired"
  - "tcp,127.0.0.1:6555,example.com:53"
"#,
        );

        let (config, _) = sentinel_pass(config);

        let text =
            |value: Option<&serde_yaml_ng::Value>| value.and_then(serde_yaml_ng::Value::as_str).map(str::to_owned);
        let strings = |value: Option<&serde_yaml_ng::Value>| -> Vec<std::string::String> {
            value
                .and_then(serde_yaml_ng::Value::as_sequence)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(serde_yaml_ng::Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        };
        assert_eq!(group_members(&config, "VPN"), vec!["Live"]);
        assert_eq!(
            strings(config.get("rules")),
            vec![
                "DOMAIN,example.com,REJECT",
                "IP-CIDR,10.0.0.0/8,REJECT,no-resolve",
                "AND,((DOMAIN,example.com),(NETWORK,UDP)),REJECT",
                "DOMAIN-REGEX,^a{1,3}$,REJECT",
                "RULE-SET,Expired,VPN",
                "SUB-RULE,(NETWORK,tcp),Expired",
                "DOMAIN,example.org,Live",
                "MATCH,REJECT",
            ]
        );
        let sub_rules = config.get("sub-rules").and_then(|sub_rules| sub_rules.get("Expired"));
        assert_eq!(strings(sub_rules), vec!["DOMAIN,example.net,REJECT"]);
        let live = config.get("proxies").and_then(|proxies| proxies.get(0));
        assert_eq!(
            text(live.and_then(|live| live.get("dialer-proxy"))).as_deref(),
            Some("REJECT")
        );
        let panel = config
            .get("proxy-providers")
            .and_then(|providers| providers.get("panel"));
        let overridden = panel.and_then(|panel| panel.get("override"));
        assert_eq!(
            text(overridden.and_then(|o| o.get("dialer-proxy"))).as_deref(),
            Some("REJECT")
        );
        let inline = panel
            .and_then(|panel| panel.get("payload"))
            .and_then(|payload| payload.get(0));
        assert_eq!(
            text(inline.and_then(|node| node.get("dialer-proxy"))).as_deref(),
            Some("REJECT")
        );
        let tunnels = config.get("tunnels");
        let first = tunnels.and_then(|tunnels| tunnels.get(0));
        assert_eq!(
            text(first.and_then(|tunnel| tunnel.get("proxy"))).as_deref(),
            Some("REJECT")
        );
        assert_eq!(
            text(tunnels.and_then(|tunnels| tunnels.get(1))).as_deref(),
            Some("tcp/udp,127.0.0.1:6554,example.com:53,REJECT")
        );
        assert_eq!(
            text(tunnels.and_then(|tunnels| tunnels.get(2))).as_deref(),
            Some("tcp,127.0.0.1:6555,example.com:53")
        );
    }

    #[test]
    fn empty_proxy_list_counts_as_no_servers() {
        let config = mapping(
            r#"
proxies: []
proxy-groups:
  - name: "VPN"
    type: select
    proxies:
      - "DIRECT"
"#,
        );

        let (_, report) = sentinel_pass(config);

        assert!(report.only_sentinels);
        assert!(report.remarks.is_empty());
    }

    #[test]
    fn real_proxies_survive_sentinel_filter() {
        let config = mapping(
            r#"
proxies:
  - name: "🇳🇱 Amsterdam"
    type: vless
    server: nl02.example.net
    port: 443
    uuid: 6f1c0f6d-1a2b-4c3d-8e9f-0a1b2c3d4e5f
  - name: "local-relay"
    type: socks5
    server: 127.0.0.1
    port: 40000
  - name: "shadow"
    type: ss
    server: ss.example.net
    port: 8388
    password: secret
  - name: "direct-out"
    type: direct
proxy-groups:
  - name: "VPN"
    type: select
    proxies:
      - "🇳🇱 Amsterdam"
      - "local-relay"
      - "shadow"
      - "direct-out"
"#,
        );

        let expected = proxy_names(&config);
        let (config, report) = sentinel_pass(config);

        assert_eq!(proxy_names(&config), expected);
        assert_eq!(group_members(&config, "VPN").len(), 4);
        assert!(!report.only_sentinels);
        assert!(report.remarks.is_empty());
    }

    #[test]
    fn provider_backed_group_is_left_alone() {
        let config = mapping(
            r#"
proxies:
  - name: "🚧 Subscription limited"
    type: vless
    server: 0.0.0.0
    port: 1
    uuid: 00000000-0000-0000-0000-000000000000
proxy-providers:
  main:
    type: http
    url: https://example.net/sub
proxy-groups:
  - name: "AUTO"
    type: url-test
    use:
      - main
    proxies:
      - "🚧 Subscription limited"
  - name: "ALL"
    type: select
    include-all: true
    proxies:
      - "🚧 Subscription limited"
"#,
        );

        let (config, report) = sentinel_pass(config);

        assert!(!report.only_sentinels);
        assert!(proxy_names(&config).is_empty());
        assert!(group_members(&config, "AUTO").is_empty());
        assert!(group_members(&config, "ALL").is_empty());
    }

    #[test]
    fn include_all_providers_without_providers_still_needs_reject() {
        let config = mapping(
            r#"
proxies:
  - name: "⌛ Expired"
    type: vless
    server: 0.0.0.0
    port: 1
    uuid: 00000000-0000-0000-0000-000000000000
proxy-groups:
  - name: "ALL"
    type: select
    include-all-providers: true
    proxies:
      - "⌛ Expired"
"#,
        );

        let (config, report) = sentinel_pass(config);

        assert!(report.only_sentinels);
        assert_eq!(group_members(&config, "ALL"), vec!["REJECT".to_owned()]);
    }

    #[test]
    fn group_using_a_ghost_provider_is_repaired() {
        let config = mapping(
            r#"
proxies: []
proxy-groups:
  - name: "VPN"
    type: select
    use:
      - nowhere
    proxies: []
"#,
        );

        let (config, _) = sentinel_pass(config);

        assert_eq!(group_members(&config, "VPN"), vec!["REJECT".to_owned()]);
    }

    #[test]
    fn stale_template_group_is_repaired_even_when_nothing_was_dropped() {
        let config = mapping(
            r#"
proxies: []
proxy-groups:
  - name: "→ Remnawave"
    type: select
    proxies:
      - "NL-01"
      - "DE-01"
"#,
        );

        let (config, report) = sentinel_pass(config);

        assert!(report.only_sentinels);
        assert_eq!(group_members(&config, "→ Remnawave"), vec!["REJECT".to_owned()]);
    }

    #[test]
    fn service_nodes_do_not_hide_the_no_servers_screen() {
        let config = mapping(
            r#"
proxies:
  - name: "DIRECT"
    type: direct
  - name: "dns-out"
    type: dns
  - name: "⌛ Subscription expired"
    type: vless
    server: 0.0.0.0
    port: 1
    uuid: 00000000-0000-0000-0000-000000000000
proxy-groups:
  - name: "🎲 Авто"
    type: select
    proxies:
      - "⌛ Subscription expired"
"#,
        );

        let (config, report) = sentinel_pass(config);

        assert!(
            report.only_sentinels,
            "only service nodes are left, so there are no servers"
        );
        assert!(!report.partially_dropped);
        assert_eq!(proxy_names(&config), vec!["DIRECT", "dns-out"]);
    }

    #[test]
    fn sentinels_are_dropped_inside_an_inline_provider() {
        let config = mapping(
            r#"
proxies: []
proxy-providers:
  bundled:
    type: inline
    payload:
      - name: "⌛ Expired"
        type: vless
        server: 0.0.0.0
        port: 1
        uuid: 00000000-0000-0000-0000-000000000000
      - name: "🇳🇱 Amsterdam"
        type: vless
        server: nl02.example.net
        port: 443
        uuid: 6f1c0f6d-1a2b-4c3d-8e9f-0a1b2c3d4e5f
proxy-groups:
  - name: "VPN"
    type: select
    use:
      - bundled
"#,
        );

        let (config, report) = sentinel_pass(config);

        let payload = config
            .get("proxy-providers")
            .and_then(|value| value.get("bundled"))
            .and_then(|value| value.get("payload"))
            .and_then(|value| value.as_sequence())
            .expect("payload should stay a sequence");
        assert_eq!(payload.len(), 1);
        assert_eq!(
            payload[0].get("name").and_then(serde_yaml_ng::Value::as_str),
            Some("🇳🇱 Amsterdam")
        );
        assert!(!report.only_sentinels, "the provider still has a live node");
        assert!(report.partially_dropped);
        assert_eq!(report.remarks, vec!["⌛ Expired"]);
    }

    #[test]
    fn the_dropped_count_is_not_capped_by_the_reported_names() {
        let config = mapping(
            r#"
proxies:
  - name: "⌛ 1"
    type: vless
    server: 0.0.0.0
    port: 1
    uuid: 00000000-0000-0000-0000-000000000000
  - name: "⌛ 2"
    type: vless
    server: 0.0.0.0
    port: 1
    uuid: 00000000-0000-0000-0000-000000000000
  - name: "⌛ 3"
    type: vless
    server: 0.0.0.0
    port: 1
    uuid: 00000000-0000-0000-0000-000000000000
  - name: "⌛ 4"
    type: vless
    server: 0.0.0.0
    port: 1
    uuid: 00000000-0000-0000-0000-000000000000
  - name: "⌛ 5"
    type: vless
    server: 0.0.0.0
    port: 1
    uuid: 00000000-0000-0000-0000-000000000000
  - name: "⌛ 6"
    type: vless
    server: 0.0.0.0
    port: 1
    uuid: 00000000-0000-0000-0000-000000000000
  - name: "🇳🇱 Amsterdam"
    type: vless
    server: nl02.example.net
    port: 443
    uuid: 6f1c0f6d-1a2b-4c3d-8e9f-0a1b2c3d4e5f
proxy-groups:
  - name: "🎲 Авто"
    type: select
    proxies:
      - "⌛ 1"
      - "🇳🇱 Amsterdam"
"#,
        );

        let (_, report) = sentinel_pass(config);

        assert!(report.partially_dropped);
        assert_eq!(report.remarks.len(), MAX_REPORTED_REMARKS);
        assert_eq!(report.dropped_total, 6);
    }

    #[test]
    fn nameless_sentinels_are_still_counted() {
        let config = mapping(
            r"
proxies:
  - type: vless
    server: 0.0.0.0
    port: 1
    uuid: 00000000-0000-0000-0000-000000000000
  - type: vless
    server: 0.0.0.0
    port: 1
    uuid: 00000000-0000-0000-0000-000000000000
  - type: vless
    server: 0.0.0.0
    port: 1
    uuid: 00000000-0000-0000-0000-000000000000
",
        );

        let (_, report) = sentinel_pass(config);

        assert_eq!(report.dropped_total, 3);
        assert!(report.remarks.is_empty());
    }

    #[test]
    fn a_name_shared_by_a_proxy_and_a_provider_entry_is_reported_once() {
        let config = mapping(
            r#"
proxies:
  - name: "⌛ Expired"
    type: vless
    server: 0.0.0.0
    port: 1
    uuid: 00000000-0000-0000-0000-000000000000
  - name: "🇳🇱 Amsterdam"
    type: vless
    server: nl02.example.net
    port: 443
    uuid: 6f1c0f6d-1a2b-4c3d-8e9f-0a1b2c3d4e5f
proxy-providers:
  bundled:
    type: inline
    payload:
      - name: "⌛ Expired"
        type: vless
        server: 0.0.0.0
        port: 1
        uuid: 00000000-0000-0000-0000-000000000000
      - name: "🇩🇪 Berlin"
        type: vless
        server: de01.example.net
        port: 443
        uuid: 6f1c0f6d-1a2b-4c3d-8e9f-0a1b2c3d4e60
proxy-groups:
  - name: "VPN"
    type: select
    use:
      - bundled
"#,
        );

        let (_, report) = sentinel_pass(config);

        assert_eq!(report.dropped_total, 2);
        assert_eq!(report.remarks, vec!["⌛ Expired"]);
    }

    #[test]
    fn a_remote_provider_still_suppresses_the_no_servers_screen() {
        let config = mapping(
            r#"
proxies: []
proxy-providers:
  main:
    type: http
    url: https://example.net/sub
proxy-groups:
  - name: "VPN"
    type: select
    use:
      - main
"#,
        );

        let (_, report) = sentinel_pass(config);

        assert!(!report.only_sentinels);
    }

    #[test]
    fn a_rejected_group_unpins_the_providers_that_download_through_it() {
        let config = mapping(
            r#"
proxies: []
proxy-groups:
  - name: "🎲 Авто"
    type: select
    proxies: []
  - name: "🚫 Недоступные сайты"
    type: select
    proxies:
      - "🎲 Авто"
      - "DIRECT"
rule-providers:
  ru-blocked:
    type: http
    behavior: domain
    url: https://example.net/ru.mrs
    proxy: "🚫 Недоступные сайты"
  local-list:
    type: http
    behavior: classical
    url: https://example.net/local.yaml
    proxy: "DIRECT"
proxy-providers:
  extra:
    type: http
    url: https://example.net/extra
    proxy: "🎲 Авто"
"#,
        );

        let (config, _) = sentinel_pass(config);

        assert_eq!(group_members(&config, "🎲 Авто"), vec!["REJECT".to_owned()]);
        assert!(
            config
                .get("rule-providers")
                .and_then(|value| value.get("ru-blocked"))
                .and_then(|value| value.get("proxy"))
                .is_none(),
            "a provider that downloads through a dead group must go direct"
        );
        assert_eq!(
            config
                .get("rule-providers")
                .and_then(|value| value.get("local-list"))
                .and_then(|value| value.get("proxy"))
                .and_then(serde_yaml_ng::Value::as_str),
            Some("DIRECT"),
            "a healthy path must be left alone"
        );
        assert!(
            config
                .get("proxy-providers")
                .and_then(|value| value.get("extra"))
                .and_then(|value| value.get("proxy"))
                .is_none()
        );
    }

    #[test]
    fn a_live_subscription_leaves_provider_pins_alone() {
        let config = mapping(
            r#"
proxies:
  - name: "🇳🇱 Amsterdam"
    type: vless
    server: nl02.example.net
    port: 443
    uuid: 6f1c0f6d-1a2b-4c3d-8e9f-0a1b2c3d4e5f
proxy-groups:
  - name: "🎲 Авто"
    type: select
    proxies:
      - "🇳🇱 Amsterdam"
  - name: "🚫 Недоступные сайты"
    type: select
    proxies:
      - "🎲 Авто"
rule-providers:
  ru-blocked:
    type: http
    behavior: domain
    url: https://example.net/ru.mrs
    proxy: "🚫 Недоступные сайты"
"#,
        );

        let expected = config.clone();
        let (config, report) = sentinel_pass(config);

        assert_eq!(config, expected, "a live config must not be touched");
        assert!(!report.only_sentinels);
        assert!(!report.partially_dropped);
    }

    #[test]
    fn a_cycle_between_groups_does_not_unpin_providers() {
        let config = mapping(
            r#"
proxies: []
proxy-groups:
  - name: "dead"
    type: select
    proxies: []
  - name: "a"
    type: select
    proxies:
      - "b"
  - name: "b"
    type: select
    proxies:
      - "a"
rule-providers:
  looped:
    type: http
    behavior: domain
    url: https://example.net/list.mrs
    proxy: "a"
"#,
        );

        let (config, _) = sentinel_pass(config);

        assert_eq!(
            config
                .get("rule-providers")
                .and_then(|value| value.get("looped"))
                .and_then(|value| value.get("proxy"))
                .and_then(serde_yaml_ng::Value::as_str),
            Some("a")
        );
    }

    #[test]
    fn an_expired_inline_payload_is_kept_so_the_core_still_starts() {
        let config = mapping(
            r#"
proxies: []
proxy-providers:
  bundled:
    type: inline
    payload:
      - name: "⌛ Expired"
        type: vless
        server: 0.0.0.0
        port: 1
        uuid: 00000000-0000-0000-0000-000000000000
proxy-groups:
  - name: "VPN"
    type: select
    use:
      - bundled
"#,
        );

        let expected = config.clone();
        let (config, report) = sentinel_pass(config);

        assert_eq!(
            config.get("proxy-providers"),
            expected.get("proxy-providers"),
            "an emptied payload makes the core reject the whole config"
        );
        assert!(report.only_sentinels);
        assert!(report.remarks.is_empty());
        assert!(!report.partially_dropped);
    }

    #[test]
    fn a_file_provider_also_suppresses_the_no_servers_screen() {
        let config = mapping(
            r#"
proxies: []
proxy-providers:
  bundled:
    type: file
    path: ./bundled.yaml
proxy-groups:
  - name: "VPN"
    type: select
    use:
      - bundled
"#,
        );

        let (_, report) = sentinel_pass(config);

        assert!(
            !report.only_sentinels,
            "the core reads those nodes from a file we cannot look into"
        );
    }

    #[test]
    fn a_fallback_group_with_a_live_member_keeps_the_provider_pins() {
        let config = mapping(
            r#"
proxies:
  - name: "🇳🇱 Amsterdam"
    type: vless
    server: nl02.example.net
    port: 443
    uuid: 6f1c0f6d-1a2b-4c3d-8e9f-0a1b2c3d4e5f
proxy-groups:
  - name: "🎲 Авто"
    type: select
    proxies: []
  - name: "🛡 Резерв"
    type: fallback
    proxies:
      - "🎲 Авто"
      - "🇳🇱 Amsterdam"
  - name: "🕳 Пусто"
    type: fallback
    proxies:
      - "🎲 Авто"
rule-providers:
  ru-blocked:
    type: http
    behavior: domain
    url: https://example.net/ru.mrs
    proxy: "🛡 Резерв"
  ua-blocked:
    type: http
    behavior: domain
    url: https://example.net/ua.mrs
    proxy: "🕳 Пусто"
"#,
        );

        let (config, _) = sentinel_pass(config);

        assert_eq!(group_members(&config, "🎲 Авто"), vec!["REJECT".to_owned()]);
        assert_eq!(
            config
                .get("rule-providers")
                .and_then(|value| value.get("ru-blocked"))
                .and_then(|value| value.get("proxy"))
                .and_then(serde_yaml_ng::Value::as_str),
            Some("🛡 Резерв"),
            "a fallback group picks its outlet by health, so a dead member does not kill it"
        );
        assert!(
            config
                .get("rule-providers")
                .and_then(|value| value.get("ua-blocked"))
                .and_then(|value| value.get("proxy"))
                .is_none(),
            "every member of that fallback group is dead"
        );
    }

    #[test]
    fn a_compatible_member_is_dropped_from_groups() {
        let config = mapping(
            r#"
proxies:
  - name: "🇳🇱 Amsterdam"
    type: vless
    server: nl02.example.net
    port: 443
    uuid: 6f1c0f6d-1a2b-4c3d-8e9f-0a1b2c3d4e5f
proxy-groups:
  - name: "VPN"
    type: select
    proxies:
      - "🇳🇱 Amsterdam"
      - "COMPATIBLE"
      - "DIRECT"
"#,
        );

        let (config, _) = sentinel_pass(config);

        assert_eq!(
            group_members(&config, "VPN"),
            vec!["🇳🇱 Amsterdam".to_owned(), "DIRECT".to_owned()],
            "COMPATIBLE is a silent DIRECT, a subscription must not smuggle it into a group"
        );
    }

    #[test]
    fn key_based_nodes_are_not_sentinels() {
        let config = mapping(
            r#"
proxies:
  - name: "WG relay"
    type: wireguard
    server: relay.example.net
    port: 1
    private-key: aGVsbG8gd29ybGQgdGhpcyBpcyBhIGtleQ==
proxy-groups:
  - name: "VPN"
    type: select
    proxies:
      - "WG relay"
"#,
        );

        let (config, report) = sentinel_pass(config);

        assert!(!report.only_sentinels);
        assert_eq!(group_members(&config, "VPN"), vec!["WG relay".to_owned()]);
    }
    #[test]
    fn the_dns_server_stays_on_the_loopback_while_sharing_is_off() {
        // Открытые адреса прижимаются к петле, порт сохраняется.
        for open in [":53", "0.0.0.0:53", "::53", "[::]:1053", "*:5353"] {
            let mut config = mapping(&format!("{{dns: {{listen: \"{open}\"}}}}"));
            super::clamp_dns_listen(&mut config, false);
            let listen = config["dns"]["listen"].as_str().map(str::to_owned);
            assert!(
                listen.as_deref().is_some_and(|text| text.starts_with("127.0.0.1:")),
                "{open} остался открытым: {listen:?}"
            );
        }

        // Петля и так в порядке — не трогаем.
        for kept in ["127.0.0.1:1053", "[::1]:53", "localhost:6868"] {
            let mut config = mapping(&format!("{{dns: {{listen: \"{kept}\"}}}}"));
            super::clamp_dns_listen(&mut config, false);
            assert_eq!(config["dns"]["listen"].as_str(), Some(kept));
        }

        // При открытой человеком раздаче решает он.
        let mut sharing = mapping("{dns: {listen: \":53\"}}");
        super::clamp_dns_listen(&mut sharing, true);
        assert_eq!(sharing["dns"]["listen"].as_str(), Some(":53"));

        // Неразбираемое значение снимается целиком: лучше не слушать вовсе.
        for bad in ["\"ноль\"", "\"127.0.0.1\"", "\"127.0.0.1:70000\"", "53"] {
            let mut config = mapping(&format!("{{dns: {{listen: {bad}}}}}"));
            super::clamp_dns_listen(&mut config, false);
            assert!(
                config["dns"]
                    .as_mapping()
                    .is_some_and(|dns| !dns.contains_key("listen")),
                "{bad} не снят"
            );
        }

        // Пустое значение — это «не слушать», оно и так безопасно.
        let mut empty = mapping("{dns: {listen: \"\"}}");
        super::clamp_dns_listen(&mut empty, false);
        assert_eq!(empty["dns"]["listen"].as_str(), Some(""));

        // Блока DNS нет — делать нечего.
        let mut none = mapping("{mode: rule}");
        super::clamp_dns_listen(&mut none, false);
        assert!(!none.contains_key("dns"));
    }

    #[test]
    fn the_dns_server_faces_the_lan_only_when_the_user_opened_sharing() {
        let listen = |text: &str, subscription_wants| {
            let (config, _) = super::share_with_the_lan(mapping(text), false, subscription_wants, false);
            config["dns"]["listen"].as_str().map(str::to_owned)
        };
        // Человек включил, а список не читается — раздача не открыта.
        assert_eq!(
            listen(
                r#"{allow-lan: true, lan-allowed-ips: "192.168.1.0/24", dns: {listen: ":53"}}"#,
                false
            )
            .as_deref(),
            Some("127.0.0.1:53")
        );
        // Раздачу открыла подписка под своим списком — резолвер ей не отдаём.
        assert_eq!(
            listen(
                r#"{allow-lan: false, lan-allowed-ips: ["192.168.1.0/24"], dns: {listen: ":53"}}"#,
                true
            )
            .as_deref(),
            Some("127.0.0.1:53")
        );
        assert_eq!(
            listen(r#"{allow-lan: true, dns: {listen: ":53"}}"#, false).as_deref(),
            Some(":53")
        );
    }

    #[test]
    fn an_unusable_subscription_port_is_dropped_and_the_default_takes_over() {
        for bad in ["0", "70000", "\"7890\"", "true"] {
            let mut config = mapping(&format!("{{mixed-port: {bad}}}"));
            super::drop_an_unusable_subscription_port(&mut config);
            assert!(!config.contains_key("mixed-port"), "не выброшен порт {bad}");
            super::fill_the_ladder_defaults(&mut config);
            assert_eq!(
                config.get("mixed-port").and_then(serde_yaml_ng::Value::as_u64),
                Some(u64::from(crate::constants::network::ports::DEFAULT_MIXED))
            );
        }

        let mut good = mapping("{mixed-port: 7890}");
        super::drop_an_unusable_subscription_port(&mut good);
        assert_eq!(
            good.get("mixed-port").and_then(serde_yaml_ng::Value::as_u64),
            Some(7890),
            "годный порт подписки остаётся"
        );
    }

    #[test]
    fn our_ladder_value_of_the_wrong_type_never_overrides_the_subscription() {
        for bad in ["3", "true", "[]"] {
            assert!(
                !super::ladder_value_is_usable("log-level", &mapping_value(bad)),
                "log-level {bad} is not a string"
            );
        }
        assert!(super::ladder_value_is_usable("log-level", &mapping_value("\"warn\"")));

        for bad in ["\"true\"", "1", "{}"] {
            assert!(
                !super::ladder_value_is_usable("unified-delay", &mapping_value(bad)),
                "unified-delay {bad} is not a boolean"
            );
        }
        assert!(super::ladder_value_is_usable("unified-delay", &mapping_value("false")));

        for bad in ["0", "65536", "\"7890\"", "true", "-1"] {
            assert!(
                !super::ladder_value_is_usable("mixed-port", &mapping_value(bad)),
                "mixed-port {bad} is not a port"
            );
        }
        for good in ["1", "7897", "65535"] {
            assert!(
                super::ladder_value_is_usable("mixed-port", &mapping_value(good)),
                "mixed-port {good} is a port"
            );
        }
    }

    #[test]
    fn a_key_outside_the_ladder_is_taken_as_it_is() {
        for value in ["3", "\"warn\"", "true", "[]", "{}"] {
            assert!(
                super::ladder_value_is_usable("mode", &mapping_value(value)),
                "mode is not on the ladder, so {value} is not ours to judge"
            );
        }
    }

    #[test]
    fn a_ladder_default_is_read_as_its_own_type() {
        assert_eq!(super::ladder_default_value("true"), serde_yaml_ng::Value::Bool(true));
        assert_eq!(super::ladder_default_value("false"), serde_yaml_ng::Value::Bool(false));
        assert_eq!(super::ladder_default_value("7897").as_u64(), Some(7897));
        assert_eq!(super::ladder_default_value("info").as_str(), Some("info"));
    }

    #[test]
    fn the_ladder_default_port_matches_the_core_default() {
        let value = super::ladder_default_value(
            super::LADDER_DEFAULTS
                .iter()
                .find(|(key, _)| *key == "mixed-port")
                .expect("mixed-port is in the ladder")
                .1,
        );
        assert_eq!(
            value.as_u64(),
            Some(u64::from(crate::constants::network::ports::DEFAULT_MIXED))
        );
    }
}
