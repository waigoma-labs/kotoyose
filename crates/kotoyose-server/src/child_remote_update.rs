//! Host から頼む Child アプリの更新 (`app-update-remote/1`) の、Child ごとの状態。メモリだけに持つ。
//!
//! Child の名前・接続の ID・証明書の fingerprint は、認証した接続のものだけを使う (frame の本文からは取らない)。
//! 成功の印は、同じ fingerprint の Child が、頼んだ build で hello してくること。
use crate::{
    child_update::{Offer, Publication},
    state::AppState,
};
use kotoyose_protocol::{Frame, app_update_remote as remote};
use remote::{Failure, Phase, Refusal};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

/// 要求を受けたという返事を待つ長さ。
const ACCEPT_TIMEOUT: Duration = Duration::from_secs(30);
/// 取得や入れ替えが進まない、または Child が戻らないとみなすまでの長さ。作業が終わるのを待つ間は数えない。
const STALL_TIMEOUT: Duration = Duration::from_secs(600);

/// 更新を頼めるか。頼めないときは、その理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Eligibility {
    Ready,
    Offline,
    NoPackage,
    UpToDate,
    /// Host から頼める版より古い。一度だけ、その機械で更新する。
    AppTooOld,
    /// 自分では入れ替えられない入れ方 (ソースから起動した Child など)。
    Manual,
    NotAllowed,
    Updating,
}

impl Eligibility {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Ready => "The child can be updated.",
            Self::Offline => "The child is offline.",
            Self::NoPackage => "No update package is published for the child's platform.",
            Self::UpToDate => "The child is up to date.",
            Self::AppTooOld => "Update the child app once on that machine first.",
            Self::Manual => "This child installation is updated by hand.",
            Self::NotAllowed => "Turn on \"Let the Host update this app\" in the child's settings.",
            Self::Updating => "The child is already updating.",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Reason {
    Download,
    Disconnect,
    Timeout,
    Verify,
    Storage,
    Setup,
    NotAllowed,
    Unsupported,
    NoOffer,
    Busy,
    Invalid,
    NoResponse,
    DidNotReturn,
    OldBuild,
}

impl From<Failure> for Reason {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Download => Self::Download,
            Failure::Disconnect => Self::Disconnect,
            Failure::Timeout => Self::Timeout,
            Failure::Verify => Self::Verify,
            Failure::Storage => Self::Storage,
            Failure::Setup => Self::Setup,
            Failure::NotAllowed => Self::NotAllowed,
        }
    }
}

impl From<Refusal> for Reason {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::NotAllowed => Self::NotAllowed,
            Refusal::Unsupported => Self::Unsupported,
            Refusal::NoOffer => Self::NoOffer,
            Refusal::Busy => Self::Busy,
            Refusal::Invalid => Self::Invalid,
        }
    }
}

/// 今の接続が hello と状態の frame で知らせたこと。
struct Link {
    id: String,
    identity: String,
    platform: String,
    version: Option<String>,
    build_id: Option<String>,
    remote: bool,
    self_update: bool,
    allowed: bool,
    phase: Phase,
    received: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Running,
    Succeeded,
    Failed(Reason),
}

struct Job {
    identity: String,
    /// 要求を送った接続。
    link: String,
    target: Offer,
    phase: Phase,
    received: u64,
    accepted: bool,
    outcome: Outcome,
    /// 最後に進んだ時刻。切れた時刻もここに入れる。
    since: Instant,
}

#[derive(Default)]
struct Child {
    link: Option<Link>,
    job: Option<Job>,
}

#[derive(Default)]
pub(crate) struct RemoteUpdates(Mutex<HashMap<String, Child>>);

/// hello の `platform`。無いのは、項目を送らない古い Windows の Child。
pub(crate) fn hello_platform(hello: &Value) -> &str {
    match hello.get("platform") {
        None => "windows-x64",
        Some(value) => value.as_str().unwrap_or(""),
    }
}

impl Child {
    fn expire(&mut self, now: Instant) {
        let Some(job) = &mut self.job else { return };
        if job.outcome != Outcome::Running {
            return;
        }
        let waited = now.saturating_duration_since(job.since);
        let reason = if self.link.is_none() {
            (waited > STALL_TIMEOUT).then_some(Reason::DidNotReturn)
        } else if !job.accepted {
            (waited > ACCEPT_TIMEOUT).then_some(Reason::NoResponse)
        } else if matches!(job.phase, Phase::Waiting | Phase::Deferred) {
            None
        } else {
            (waited > STALL_TIMEOUT).then_some(Reason::Timeout)
        };
        if let Some(reason) = reason {
            job.outcome = Outcome::Failed(reason);
            // 途絶えた進み具合は当てにしない (まだ動いていれば、次の要求を Child が busy で断る)。
            if let Some(link) = &mut self.link {
                link.phase = Phase::Idle;
            }
        }
    }

    fn running(&self) -> bool {
        self.job
            .as_ref()
            .is_some_and(|job| job.outcome == Outcome::Running)
    }

    fn eligibility(&self, offer: Option<&Offer>) -> Eligibility {
        let Some(link) = &self.link else {
            return Eligibility::Offline;
        };
        let Some(offer) = offer else {
            return Eligibility::NoPackage;
        };
        let newer = |version: &str| {
            semver::Version::parse(version)
                .ok()
                .zip(semver::Version::parse(&offer.version).ok())
                .is_some_and(|(child, offer)| child.cmp_precedence(&offer).is_gt())
        };
        if link.build_id.as_deref() == Some(offer.build_id.as_str())
            || link.version.as_deref().is_some_and(newer)
        {
            Eligibility::UpToDate
        } else if !link.remote {
            Eligibility::AppTooOld
        } else if !link.self_update {
            Eligibility::Manual
        } else if !link.allowed {
            Eligibility::NotAllowed
        } else if self.running() || link.phase != Phase::Idle {
            Eligibility::Updating
        } else {
            Eligibility::Ready
        }
    }

    fn view(&self, offer: Option<&Offer>) -> Value {
        let eligibility = self.eligibility(offer);
        let link = self.link.as_ref();
        let percent = |received: u64, size: u64| (received.min(size) * 100 / size.max(1)).min(100);
        let mut phase = Value::Null;
        let mut progress = None;
        let mut reason = None;
        let mut version = offer.map(|offer| offer.version.clone());
        match &self.job {
            Some(job) if job.outcome == Outcome::Running => {
                version = Some(job.target.version.clone());
                phase = match link {
                    None if job.phase == Phase::Installing => json!("restarting"),
                    None => json!("reconnecting"),
                    Some(_) if !job.accepted => json!(Phase::Requested),
                    Some(_) => json!(job.phase),
                };
                if link.is_some() && job.phase == Phase::Downloading {
                    progress = Some(percent(job.received, job.target.size));
                }
            }
            job => {
                // この機械で利用者が始めた更新も、進み具合を出す。
                if let Some(link) = link.filter(|link| link.phase != Phase::Idle) {
                    phase = json!(link.phase);
                    if link.phase == Phase::Downloading {
                        progress = offer.map(|offer| percent(link.received, offer.size));
                    }
                } else if let Some(job) = job {
                    match job.outcome {
                        Outcome::Succeeded
                            if link.and_then(|link| link.build_id.as_deref())
                                == Some(job.target.build_id.as_str()) =>
                        {
                            phase = json!("updated");
                        }
                        // 公開が変わったら、前の版の失敗は出さない。
                        Outcome::Failed(failed)
                            if eligibility != Eligibility::UpToDate
                                && offer
                                    .is_none_or(|offer| offer.build_id == job.target.build_id) =>
                        {
                            phase = json!("failed");
                            reason = Some(failed);
                        }
                        _ => {}
                    }
                }
            }
        }
        json!({
            "eligibility": eligibility,
            // 許可は、Host から更新できる入れ方のときだけ意味を持つ。
            "allowed": link
                .filter(|link| link.remote && link.self_update)
                .map(|link| link.allowed),
            "target": version,
            "phase": phase,
            "percent": progress,
            "reason": reason,
        })
    }
}

impl RemoteUpdates {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Child>> {
        self.0.lock().expect("child updates")
    }

    pub(crate) fn connected(
        &self,
        name: &str,
        id: &str,
        identity: &str,
        hello: &Value,
        now: Instant,
    ) {
        let has = |feature: &str| {
            hello["features"]
                .as_array()
                .is_some_and(|features| features.iter().any(|f| f == feature))
        };
        let permission: Option<remote::Permission> =
            serde_json::from_value(hello["app_update"].clone()).ok();
        let build_id = hello["build_id"]
            .as_str()
            .filter(|build| !build.is_empty())
            .map(str::to_owned);
        let mut children = self.lock();
        let child = children.entry(name.into()).or_default();
        child.expire(now);
        child.link = Some(Link {
            id: id.into(),
            identity: identity.into(),
            platform: hello_platform(hello).into(),
            version: hello["version"].as_str().map(str::to_owned),
            build_id: build_id.clone(),
            remote: has(remote::FEATURE),
            self_update: has("app-update/1"),
            allowed: permission.is_some_and(|permission| permission.allowed),
            phase: Phase::Idle,
            received: 0,
        });
        // 同じ名前で登録し直した別の機械には、前の要求を引き継がない。
        if child
            .job
            .as_ref()
            .is_some_and(|job| job.identity != identity)
        {
            child.job = None;
        }
        if let Some(job) = &mut child.job
            && build_id.as_deref() == Some(job.target.build_id.as_str())
        {
            job.outcome = Outcome::Succeeded;
        }
    }

    pub(crate) fn disconnected(&self, name: &str, id: &str, now: Instant) {
        let mut children = self.lock();
        let Some(child) = children.get_mut(name) else {
            return;
        };
        if child.link.as_ref().is_none_or(|link| link.id != id) {
            return;
        }
        child.link = None;
        if let Some(job) = &mut child.job {
            job.since = now;
        }
    }

    pub(crate) fn status(&self, name: &str, id: &str, status: remote::Status, now: Instant) {
        let mut children = self.lock();
        let Some(child) = children.get_mut(name) else {
            return;
        };
        child.expire(now);
        let Some(link) = child.link.as_mut().filter(|link| link.id == id) else {
            return;
        };
        link.allowed = status.allowed;
        link.phase = status.phase;
        link.received = status.received;
        let Some(job) = &mut child.job else { return };
        if job.outcome != Outcome::Running {
            return;
        }
        let reconnected = job.link != id;
        if status.phase != Phase::Idle {
            if job.phase != status.phase || job.received != status.received || !job.accepted {
                job.since = now;
            }
            job.accepted = true;
            job.phase = status.phase;
            job.received = status.received;
        } else if reconnected {
            job.outcome = Outcome::Failed(match status.error {
                _ if !job.accepted => Reason::Disconnect,
                Some(failure) => failure.into(),
                None => Reason::OldBuild,
            });
        } else if job.accepted {
            job.outcome = Outcome::Failed(status.error.map_or(Reason::Busy, Reason::from));
        }
        // 受けたという返事の前の idle は、要求より先に送られた状態なので見ない。
    }

    pub(crate) fn refused(&self, name: &str, id: &str, reason: Refusal) {
        let mut children = self.lock();
        let Some(child) = children.get_mut(name) else {
            return;
        };
        let Some(link) = child.link.as_mut().filter(|link| link.id == id) else {
            return;
        };
        if reason == Refusal::NotAllowed {
            link.allowed = false;
        }
        if let Some(job) = &mut child.job
            && job.outcome == Outcome::Running
            && job.link == id
        {
            job.outcome = Outcome::Failed(reason.into());
        }
    }

    pub(crate) fn forget(&self, name: &str) {
        self.lock().remove(name);
    }

    fn platform(&self, name: &str) -> Option<String> {
        Some(self.lock().get(name)?.link.as_ref()?.platform.clone())
    }

    /// 一覧に出す状態。`offers` は platform ごとの今の公開。
    pub(crate) fn view(&self, name: &str, offers: &HashMap<&str, Offer>, now: Instant) -> Value {
        let mut children = self.lock();
        let child = children.entry(name.into()).or_default();
        child.expire(now);
        let offer = child
            .link
            .as_ref()
            .and_then(|link| offers.get(link.platform.as_str()));
        child.view(offer)
    }

    /// 頼めるなら要求を記録する。`id` は送り先の接続。
    fn begin(
        &self,
        name: &str,
        id: &str,
        offer: Option<&Offer>,
        now: Instant,
    ) -> Result<(), Eligibility> {
        let mut children = self.lock();
        let child = children.entry(name.into()).or_default();
        child.expire(now);
        match child.eligibility(offer) {
            Eligibility::Ready => {}
            other => return Err(other),
        }
        let link = child.link.as_ref().expect("ready child is connected");
        if link.id != id {
            return Err(Eligibility::Offline);
        }
        child.job = Some(Job {
            identity: link.identity.clone(),
            link: id.into(),
            target: offer.expect("ready child has an offer").clone(),
            phase: Phase::Requested,
            received: 0,
            accepted: false,
            outcome: Outcome::Running,
            since: now,
        });
        Ok(())
    }

    fn classify(&self, name: &str, offer: Option<&Offer>, now: Instant) -> Eligibility {
        let mut children = self.lock();
        let child = children.entry(name.into()).or_default();
        child.expire(now);
        child.eligibility(offer)
    }
}

/// platform ごとの今の公開。
pub(crate) async fn offers(state: &AppState) -> HashMap<&'static str, Offer> {
    let mut offers = HashMap::new();
    for platform in crate::child_update::PLATFORMS {
        if let Some(publication) = Publication::current(&state.update_dir, platform).await {
            offers.insert(platform, publication.offer);
        }
    }
    offers
}

/// 1 台に更新を頼む。送るのは今の公開の sha256 だけ。戻りは頼んだ版。
pub(crate) async fn start(state: &AppState, name: &str) -> Result<String, Eligibility> {
    let updates = &state.child_updates;
    let offer = match updates.platform(name) {
        Some(platform) => Publication::current(&state.update_dir, &platform)
            .await
            .map(|publication| publication.offer),
        None => None,
    };
    // 送り口が無いのは、未接続か、要求を知らない版。どちらかは記録から分かる。
    let Some((id, outbox)) = state.child_hub.feature_target(name, remote::FEATURE) else {
        return Err(
            match updates.classify(name, offer.as_ref(), Instant::now()) {
                Eligibility::Ready => Eligibility::Offline,
                other => other,
            },
        );
    };
    updates.begin(name, &id, offer.as_ref(), Instant::now())?;
    let offer = offer.expect("ready child has an offer");
    let frame = Frame {
        stream: 0,
        kind: remote::INSTALL.into(),
        payload: json!(remote::Install {
            sha256: offer.sha256
        }),
    };
    if outbox.try_send(frame).is_err() {
        updates.refused(name, &id, Refusal::Busy);
        return Err(Eligibility::Offline);
    }
    Ok(offer.version)
}

#[cfg(test)]
#[path = "child_remote_update_tests.rs"]
mod tests;
