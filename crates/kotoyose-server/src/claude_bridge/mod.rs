//! Claude Code を、Host の変換口 (`/v1/bridge/anthropic`) 経由で別の接続へ向ける。
mod grants;
mod launch;

// BridgeGrant は変換口の経路 (次の作業) が使う。
#[allow(unused_imports)]
pub(crate) use grants::{BridgeGrant, BridgeGrants, BridgeLease};
pub(crate) use launch::{bridge_base_url, launch_connection};
