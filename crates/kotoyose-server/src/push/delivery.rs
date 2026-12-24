//! push サービスへの送信。

use async_trait::async_trait;
use std::time::Duration;

/// push サービスへの 1 回の POST。
#[derive(Clone)]
pub(crate) struct PushRequest {
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

#[async_trait]
pub(crate) trait PushTransport: Send + Sync {
    /// 応答の status。届かなければ理由 (URL を含めない)。
    async fn post(&self, request: PushRequest) -> Result<u16, String>;
}

/// 1 回の POST の打ち切り。
pub(crate) const SEND_TIMEOUT: Duration = Duration::from_secs(10);

/// 実際の push サービスへの送信。リダイレクトは追わない (検査した先の外へ要求を出さないため)。
pub(crate) struct HttpTransport(reqwest::Client);

impl Default for HttpTransport {
    fn default() -> Self {
        Self(
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(SEND_TIMEOUT)
                .build()
                .expect("the TLS backend is built in"),
        )
    }
}

#[async_trait]
impl PushTransport for HttpTransport {
    async fn post(&self, request: PushRequest) -> Result<u16, String> {
        let mut post = self.0.post(&request.url).body(request.body);
        for (name, value) in request.headers {
            post = post.header(name, value);
        }
        match post.send().await {
            Ok(response) => Ok(response.status().as_u16()),
            // 既定の表示は URL (端末ごとの秘密) を含む。
            Err(error) => Err(error.without_url().to_string()),
        }
    }
}
