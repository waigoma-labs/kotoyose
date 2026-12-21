use std::{collections::BTreeMap, fs, path::Path};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::state::{self, Host, Settings};

const CATALOG: &str = "host-mcp-catalog.json";
const APPROVALS: &str = "host-mcp-approvals.json";
/// Host の `host_mcp_catalog` の件数の上限と共有する。
const LIMIT: usize = kotoyose_protocol::MAX_HOST_MCP_OFFERS;

#[derive(Default, Deserialize, Serialize)]
pub struct Catalog {
    pub fingerprint: String,
    pub offers: Vec<Offer>,
}

#[derive(Deserialize, Serialize)]
pub struct Offer {
    pub name: String,
    /// SHA-256 of the JSON `[name, origin, header_names]`. Any change to what the owner reviews changes it.
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// Scheme and host (and a non-default port) of the Host MCP. No path, query or credentials.
    #[serde(default)]
    pub origin: String,
    /// Header names only. Values never leave the Host. Sorted by name.
    #[serde(default)]
    pub header_names: Vec<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub all_tools: bool,
    /// Host stdio command, shown to the owner. The child never executes it.
    #[serde(default)]
    pub command: String,
    /// Host stdio arguments, shown to the owner. Values are not hidden; the child never executes them.
    #[serde(default)]
    pub args: Vec<String>,
    /// Host working directory, shown to the owner.
    #[serde(default)]
    pub cwd: String,
    /// Environment variable names only. Values, including secrets, are not part of the offer.
    #[serde(default)]
    pub env_names: Vec<String>,
}

/// The version the Host computes for an offer: SHA-256 of the JSON `[name, origin, header_names]`.
pub fn version(name: &str, origin: &str, header_names: &[String]) -> String {
    let body = serde_json::to_vec(&json!([name, origin, header_names])).expect("json");
    crate::link::fingerprint(&body)
}

impl Offer {
    /// True when `version` is the digest of the fields the owner reviews. Offers saved by an older
    /// Host (another formula) never match, so they are never injected.
    pub fn version_matches(&self) -> bool {
        self.version == version(&self.name, &self.origin, &self.header_names)
    }
}

#[derive(Default, Deserialize, Serialize)]
struct Approvals {
    fingerprint: String,
    versions: BTreeMap<String, String>,
}

pub fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// 承認の鍵や offer の名前に使える名前か。`/host-mcp/<name>` の経路に使える slug で、予約名ではない。
fn name(value: &str) -> bool {
    crate::delegation_relay::route_name(value)
}

/// offer 1 件の検証。落ちる offer だけを捨てるために、1 件ずつ判定する。
fn offer_is_valid(offer: &Offer) -> bool {
    use kotoyose_protocol::{
        MAX_HOST_MCP_DESCRIPTION_BYTES, MAX_HOST_MCP_HEADER_NAME_BYTES, MAX_HOST_MCP_HEADER_NAMES,
        MAX_HOST_MCP_ORIGIN_BYTES,
    };
    name(&offer.name)
        && digest(&offer.version)
        && offer.version_matches()
        && offer.description.len() <= MAX_HOST_MCP_DESCRIPTION_BYTES
        && offer.origin.len() <= MAX_HOST_MCP_ORIGIN_BYTES
        && !offer.origin.chars().any(char::is_control)
        && offer.header_names.len() <= MAX_HOST_MCP_HEADER_NAMES
        && offer.header_names.iter().all(|name| {
            !name.is_empty()
                && name.len() <= MAX_HOST_MCP_HEADER_NAME_BYTES
                && !name.chars().any(char::is_control)
        })
        && offer.tools.len() <= LIMIT
        && offer.tools.iter().all(|tool| tool.len() <= 512)
        && offer.command.len() <= 4096
        && !offer.command.chars().any(char::is_control)
        && offer.args.len() <= 64
        && offer
            .args
            .iter()
            .all(|arg| arg.len() <= 4096 && !arg.chars().any(char::is_control))
        && offer.cwd.len() <= 4096
        && !offer.cwd.chars().any(char::is_control)
        && offer.env_names.len() <= 64
        && offer.env_names.iter().all(|name| {
            !name.is_empty()
                && name.len() <= 256
                && !name.contains('=')
                && !name.chars().any(char::is_control)
        })
}

/// 検証を通った offer だけを残す。形が読めない・検証に落ちる・名前が重なる offer は捨てる
/// (捨てた名前は catalog から消え、拒否側になる)。
///
/// 名前の重なりは、検証の**前**に、読めた全エントリの名前で数える。`[docs (正常), docs (検証落ち)]` は
/// どちらが正しいか決められないので、正常な方も捨てる。
fn accepted_offers(values: &[Value]) -> Vec<Offer> {
    let parsed: Vec<Offer> = values
        .iter()
        .filter_map(|value| serde_json::from_value::<Offer>(value.clone()).ok())
        .collect();
    let mut seen = std::collections::BTreeMap::<&str, usize>::new();
    for offer in &parsed {
        *seen.entry(offer.name.as_str()).or_default() += 1;
    }
    let unique: std::collections::BTreeSet<String> = seen
        .into_iter()
        .filter(|(_, count)| *count == 1)
        .map(|(name, _)| name.to_owned())
        .collect();
    parsed
        .into_iter()
        .filter(|offer| unique.contains(&offer.name) && offer_is_valid(offer))
        .collect()
}

/// Host が送った catalog を保存する。
///
/// 1 件の offer の検証落ちでは全体を弾かず、その offer だけを捨てて残りを保存する。
/// fingerprint が不正・offers が配列でない・件数が上限を超える、など全体を弾くときも、
/// 保存済みの catalog はこの fingerprint 用の空に書き換える (古い許可対象を残さない)。
pub fn store_catalog(home: &Path, fingerprint: &str, payload: &Value) -> Result<()> {
    let accepted = match payload["offers"].as_array() {
        Some(values) if digest(fingerprint) && values.len() <= LIMIT => {
            Some(accepted_offers(values))
        }
        _ => None,
    };
    let rejected = accepted.is_none();
    let catalog = Catalog {
        fingerprint: fingerprint.to_owned(),
        offers: accepted.unwrap_or_default(),
    };
    state::write_private(&home.join(CATALOG), &serde_json::to_vec(&catalog)?)?;
    ensure!(!rejected, "invalid MCP catalog");
    Ok(())
}

pub fn catalog(home: &Path) -> Catalog {
    match Host::load(home) {
        Ok(host) => catalog_for(home, &host.fingerprint),
        Err(_) => Catalog::default(),
    }
}

/// The stored catalog, only when it was delivered by the Host with this fingerprint.
pub fn catalog_for(home: &Path, fingerprint: &str) -> Catalog {
    state::read_json::<Catalog>(&home.join(CATALOG))
        .ok()
        .filter(|catalog| catalog.fingerprint == fingerprint)
        .unwrap_or_default()
}

/// Why a requested Host MCP is not allowed. The turn warns by cause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Not in the current catalog (or the catalog hasn't arrived, or the offer doesn't verify).
    NotOffered,
    /// Offered, but this child has no approval for it.
    NotApproved,
    /// Approved earlier, but the offer's version changed since.
    Changed,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Decision {
    pub allowed: Vec<String>,
    pub refused: Vec<(String, Refusal)>,
}

/// Splits the Host MCP names a turn asks for into allowed and refused (with the cause).
///
/// A name is allowed only when the current catalog offers it with a version that checks out and
/// either auto-approve is on for *this* Host (its fingerprint is the one recorded when the owner
/// turned it on) or the owner approved exactly that name + version. The reserved name never passes.
pub fn partition(
    home: &Path,
    fingerprint: &str,
    settings: &Settings,
    names: &[String],
) -> Decision {
    let auto_approve = settings.auto_approves(fingerprint);
    let catalog = catalog_for(home, fingerprint);
    let approvals = if auto_approve {
        BTreeMap::new()
    } else {
        approved(home, fingerprint)
    };
    let mut decision = Decision::default();
    for name in names {
        if decision.allowed.contains(name) || decision.refused.iter().any(|(seen, _)| seen == name)
        {
            continue;
        }
        let offer = catalog
            .offers
            .iter()
            .find(|offer| &offer.name == name && offer.version_matches())
            .filter(|_| self::name(name));
        let verdict = match offer {
            None => Err(Refusal::NotOffered),
            Some(_) if auto_approve => Ok(()),
            Some(offer) => match approvals.get(name) {
                Some(version) if version == &offer.version => Ok(()),
                Some(_) => Err(Refusal::Changed),
                None => Err(Refusal::NotApproved),
            },
        };
        match verdict {
            Ok(()) => decision.allowed.push(name.clone()),
            Err(cause) => decision.refused.push((name.clone(), cause)),
        }
    }
    decision
}

pub fn approved(home: &Path, fingerprint: &str) -> BTreeMap<String, String> {
    let path = home.join(APPROVALS);
    let Ok(metadata) = fs::symlink_metadata(&path) else {
        return BTreeMap::new();
    };
    if !metadata.is_file() || metadata.len() > 65536 {
        return BTreeMap::new();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return BTreeMap::new();
        }
    }
    state::read_json::<Approvals>(&path)
        .ok()
        .filter(|row| row.fingerprint == fingerprint)
        .map(|row| {
            let versions: BTreeMap<_, _> = row
                .versions
                .into_iter()
                .filter(|(key, version)| name(key) && digest(version))
                .collect();
            if versions.len() > LIMIT {
                BTreeMap::new()
            } else {
                versions
            }
        })
        .unwrap_or_default()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    fingerprint: String,
    name: String,
    version: String,
    approve: bool,
}

pub fn edit(home: &Path, edit: Edit) -> Result<()> {
    ensure!(digest(&edit.fingerprint), "MCP relay is unavailable");
    let host = Host::load(home).context("MCP relay requires an enrolled host")?;
    ensure!(
        edit.fingerprint == host.fingerprint,
        "MCP host changed. Reload and review again."
    );
    let mut versions = approved(home, &host.fingerprint);
    if edit.approve {
        let catalog = catalog(home);
        ensure!(
            catalog.fingerprint == host.fingerprint
                && catalog.offers.iter().any(|offer| offer.name == edit.name
                    && offer.version == edit.version
                    && offer.version_matches()),
            "MCP publication changed. Reload and review again."
        );
        versions.retain(|name, version| {
            catalog
                .offers
                .iter()
                .any(|offer| &offer.name == name && &offer.version == version)
        });
        versions.insert(edit.name, edit.version);
    } else {
        ensure!(
            versions.get(&edit.name) == Some(&edit.version),
            "MCP approval changed. Reload and review again."
        );
        versions.remove(&edit.name);
    }
    state::write_private(
        &home.join(APPROVALS),
        &serde_json::to_vec(&Approvals {
            fingerprint: host.fingerprint,
            versions,
        })?,
    )
}

#[cfg(test)]
#[path = "host_mcp_tests.rs"]
mod tests;
