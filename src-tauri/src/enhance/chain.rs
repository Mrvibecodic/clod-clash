use super::SeqMap;
use crate::{
    config::PrfItem,
    utils::{dirs, help},
};
use clash_verge_logging::{Type, logging};
use serde_yaml_ng::Mapping;
use smartstring::alias::String;
use tokio::fs;

#[derive(Debug, Clone)]
pub struct ChainItem {
    pub uid: String,
    pub data: ChainType,
}

#[derive(Debug, Clone)]
pub enum ChainType {
    Merge(Mapping),
    Script(String),
    Rules(SeqMap),
    Proxies(SeqMap),
    Groups(SeqMap),
}

async fn read_lists(path: &std::path::PathBuf, itype: &str) -> Option<SeqMap> {
    help::read_seq_map(path)
        .await
        .inspect_err(|err| {
            logging!(
                warn,
                Type::Config,
                "свои {itype} не прочитаны и в конфиг не вошли: {err:#}"
            );
        })
        .ok()
}

pub trait AsyncChainItemFrom {
    async fn from_async(item: &PrfItem) -> Option<ChainItem>;
}

impl AsyncChainItemFrom for Option<ChainItem> {
    async fn from_async(item: &PrfItem) -> Self {
        let itype = item.itype.as_ref()?.as_str();
        let file = item.file.clone()?;
        let uid = item.uid.clone().unwrap_or_else(|| "".into());
        let path = dirs::app_profiles_dir().ok()?.join(file.as_str());

        if !path.exists() {
            return None;
        }

        match itype {
            "script" => Some(ChainItem {
                uid,
                data: ChainType::Script(fs::read_to_string(path).await.ok()?.into()),
            }),
            "merge" => Some(ChainItem {
                uid,
                data: ChainType::Merge(help::read_mapping(&path).await.ok()?),
            }),
            "rules" => Some(ChainItem {
                data: ChainType::Rules(read_lists(&path, itype).await?),
                uid,
            }),
            "proxies" => Some(ChainItem {
                data: ChainType::Proxies(read_lists(&path, itype).await?),
                uid,
            }),
            "groups" => Some(ChainItem {
                data: ChainType::Groups(read_lists(&path, itype).await?),
                uid,
            }),
            _ => None,
        }
    }
}
impl ChainItem {
    pub fn builtin() -> Self {
        Self::to_script("verge_hy_alpn", include_str!("./builtin/meta_hy_alpn.js"))
    }

    pub fn to_script<U: Into<String>, D: Into<String>>(uid: U, data: D) -> Self {
        Self {
            uid: uid.into(),
            data: ChainType::Script(data.into()),
        }
    }
}
