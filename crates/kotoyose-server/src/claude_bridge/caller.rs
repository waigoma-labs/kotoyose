//! 変換口の呼び出し元の確認。同じ機械の Claude Code が持つ `kyb_` トークンだけを通す。
use super::{BridgeGrant, route::error_response};
use crate::{
    auth::{bearer_token, reject_foreign_origin},
    claude_bridge::grants::TOKEN_PREFIX,
    state::AppState,
};
use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::{StatusCode, request::Parts},
    response::Response,
};
use std::{net::SocketAddr, sync::Arc};

/// 認証済みの呼び出し。行き先 (接続とモデル) はトークンから決まり、本文では選べない。
pub(crate) struct BridgeCaller(pub Arc<BridgeGrant>);

impl FromRequestParts<Arc<AppState>> for BridgeCaller {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let forbidden = |message: &str| {
            error_response(StatusCode::FORBIDDEN, "permission_error", message, None)
        };
        reject_foreign_origin(parts).map_err(|_| forbidden("origin not allowed"))?;
        // 中継を挟んだ要求は、同じ機械の Claude Code からではない。
        if ["x-forwarded-for", "forwarded", "x-real-ip"]
            .iter()
            .any(|name| parts.headers.contains_key(*name))
        {
            return Err(forbidden("forwarded requests are not allowed"));
        }
        let ip = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ConnectInfo(addr)| addr.ip().to_canonical())
            .ok_or_else(|| forbidden("peer address is unknown"))?;
        let bound = state.bound.get().map(|addr| addr.ip().to_canonical());
        if !ip.is_loopback() && bound != Some(ip) {
            return Err(forbidden("only local callers are allowed"));
        }
        let unauthorized = || {
            error_response(
                StatusCode::UNAUTHORIZED,
                "authentication_error",
                "invalid or missing bridge token",
                None,
            )
        };
        // 別の種類の Bearer が x-api-key を隠さないよう、kyb_ で始まる最初のものを使う。
        let api_key = parts
            .headers
            .get("x-api-key")
            .and_then(|value| value.to_str().ok());
        let token = [bearer_token(&parts.headers), api_key]
            .into_iter()
            .flatten()
            .find(|token| token.starts_with(TOKEN_PREFIX))
            .ok_or_else(unauthorized)?;
        state
            .bridge_grants
            .lookup(token)
            .map(Self)
            .ok_or_else(unauthorized)
    }
}
